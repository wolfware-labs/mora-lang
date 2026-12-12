//! Checked, owned MIR and milestone deferrals for the embedded standard library.

mod decode;
mod encode;
mod validate;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use mora_hir::{BodyOwner, CodecError, Decoder, Encoder, StdIds, body, body_owners};
use mora_span::{Db, Project, SourceFile};

use crate::{Mir, Waiting, mir, waiting};

/// The longest `what` of a waiting record, in bytes.
const MAX_WAITING_WHAT: usize = 1024;

/// One checked owner from the standard library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StdBody {
    Mir(Mir),
    Waiting(Waiting),
}

/// The whole body table, rebound to one live embedded project.
pub struct StdBodies {
    project: Project,
    records: HashMap<(SourceFile, BodyOwner), StdBody>,
}

impl StdBodies {
    /// Encodes all eligible owners in live file and declaration order.
    ///
    /// The caller must check diagnostics for the standard library before
    /// asking its source queries to lower code.
    pub fn encode(
        db: &dyn Db,
        project: Project,
        max_payload: usize,
    ) -> Result<Vec<u8>, CodecError> {
        let ids = StdIds::new(db, project)?;
        let mut writer = Encoder::new(max_payload);
        let owners = owners(db, project);
        writer.count::<((SourceFile, BodyOwner), StdBody)>(owners.len())?;
        let mut validation = validate::Budget::new();
        for (file, owner) in owners {
            ids.write_file(&mut writer, file)?;
            StdIds::write_owner(&mut writer, owner)?;
            if let Some(wait) = waiting(db, project, file, owner) {
                writer.byte(0)?;
                encode::waiting(&ids, &mut writer, file.id(db), wait)?;
            } else {
                writer.byte(1)?;
                let mir = mir(db, project, file, owner);
                let context = validate::Owner::new(db, &ids, project, file, owner);
                let shapes = context.shapes()?;
                validation.check(&context, &shapes, mir)?;
                encode::mir(&context, &shapes, &mut writer, mir)?;
            }
        }
        Ok(writer.finish())
    }

    /// Checks every owner before returning any body to its consumer.
    pub fn decode(
        db: &dyn Db,
        project: Project,
        payload: &[u8],
        max_payload: usize,
    ) -> Result<Self, CodecError> {
        let ids = StdIds::new(db, project)?;
        let mut reader = Decoder::new(payload, max_payload)?;
        let owners = owners(db, project);
        if reader.count::<((SourceFile, BodyOwner), StdBody)>(6)? != owners.len() {
            return Err(CodecError::Invalid);
        }
        let mut records = HashMap::with_capacity(owners.len());
        let mut validation = validate::Budget::new();
        for (file, owner) in owners {
            if ids.read_file(&mut reader)? != file {
                return Err(CodecError::Invalid);
            }
            StdIds::read_owner(&mut reader, owner)?;
            let entry = match reader.byte()? {
                0 => StdBody::Waiting(decode::waiting(&ids, &mut reader, file.id(db))?),
                1 => {
                    let context = validate::Owner::new(db, &ids, project, file, owner);
                    let shapes = context.shapes()?;
                    let mir = decode::mir(&context, &shapes, &mut reader)?;
                    validation.check(&context, &shapes, &mir)?;
                    StdBody::Mir(mir)
                }
                _ => return Err(CodecError::Invalid),
            };
            records.insert((file, owner), entry);
        }
        reader.finish()?;
        Ok(Self { project, records })
    }

    pub fn get(&self, project: Project, file: SourceFile, owner: BodyOwner) -> Option<&StdBody> {
        if project != self.project {
            return None;
        }
        self.records.get(&(file, owner))
    }
}

fn owners(db: &dyn Db, project: Project) -> Vec<(SourceFile, BodyOwner)> {
    project
        .files(db)
        .iter()
        .flat_map(|&file| {
            body_owners(db, file).into_iter().filter_map(move |owner| {
                body(db, file, owner)
                    .root
                    .is_some()
                    .then_some((file, owner))
            })
        })
        .collect()
}
