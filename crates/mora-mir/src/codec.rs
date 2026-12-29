//! Checked, owned MIR and milestone deferrals for the embedded standard library.

mod decode;
mod encode;
mod validate;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use mora_hir::{
    BodyOwner, CodecError, Decoder, Encoder, ItemId, ItemKind, Milestone, StdIds, body,
    body_owners, instance_fields, item_tree,
};
use mora_span::{Db, Project, SourceFile};

use crate::eval::{ConstKey, ConstValues, Evaluated, StdValues, const_values, constants};
use crate::lower::consts::key_ty;
use crate::lower::later::Later;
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
    values: ConstValues,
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
        let keys = value_keys(db, project);
        let values = const_values(db, project);
        if keys
            .iter()
            .any(|&key| matches!(values.get(key), None | Some(Evaluated::Failed(_))))
        {
            return Err(CodecError::Invalid);
        }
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
        writer.count::<(ConstKey, Evaluated)>(keys.len())?;
        for key in keys {
            ids.write_file(&mut writer, key.file())?;
            StdIds::write_owner(&mut writer, key.owner(db))?;
            match values.get(key) {
                Some(Evaluated::Later(later)) => {
                    if later.what.is_empty() || later.what.len() > MAX_WAITING_WHAT {
                        return Err(CodecError::Invalid);
                    }
                    writer.byte(0)?;
                    writer.text(&later.what)?;
                    writer.byte(later.milestone.phase)?;
                    writer.byte(later.milestone.number)?;
                }
                Some(Evaluated::Value(value)) => {
                    let ty = key_ty(db, project, key).ok_or(CodecError::Invalid)?;
                    if !value.has_shape(db, &ty) {
                        return Err(CodecError::Invalid);
                    }
                    writer.byte(1)?;
                    encode::value(&ids, &mut writer, value)?;
                }
                _ => return Err(CodecError::Invalid),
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
        let keys = value_keys(db, project);
        if reader.count::<(ConstKey, Evaluated)>(10)? != keys.len() {
            return Err(CodecError::Invalid);
        }
        let mut values = HashMap::with_capacity(keys.len());
        for &key in &keys {
            if ids.read_file(&mut reader)? != key.file() {
                return Err(CodecError::Invalid);
            }
            StdIds::read_owner(&mut reader, key.owner(db))?;
            let evaluated = match reader.byte()? {
                0 => {
                    let what = reader.text()?;
                    if what.is_empty() || what.len() > MAX_WAITING_WHAT {
                        return Err(CodecError::Invalid);
                    }
                    Evaluated::Later(Later {
                        what: what.to_owned(),
                        milestone: Milestone::new(reader.byte()?, reader.byte()?),
                    })
                }
                1 => {
                    let ty = key_ty(db, project, key).ok_or(CodecError::Invalid)?;
                    Evaluated::Value(decode::value(&ids, &mut reader, &ty, 0)?)
                }
                _ => return Err(CodecError::Invalid),
            };
            if values.insert(key, evaluated).is_some() {
                return Err(CodecError::Invalid);
            }
        }
        reader.finish()?;
        let table = Self {
            project,
            records,
            values: ConstValues::from_cache(values),
        };
        if keys.into_iter().any(|key| table.values.get(key).is_none()) {
            return Err(CodecError::Invalid);
        }
        Ok(table)
    }

    /// Provides the decoded values once, before the first query of the
    /// build, in the database that decoded this table. Repeated calls
    /// leave the first input in place.
    ///
    /// Salsa does not track the absence of a singleton. If the standard
    /// library's constants were already evaluated, the memoized result
    /// stays in use. It came from the same embedded source.
    pub fn provide_values(&self, db: &dyn Db) {
        if StdValues::try_get(db).is_none() {
            StdValues::new(db, self.project, self.values.clone());
        }
    }

    pub fn get(&self, project: Project, file: SourceFile, owner: BodyOwner) -> Option<&StdBody> {
        if project != self.project {
            return None;
        }
        self.records.get(&(file, owner))
    }
}

/// The declarations alone determine the order, even on a cache hit.
fn value_keys(db: &dyn Db, project: Project) -> Vec<ConstKey> {
    let files = project.files(db);
    let mut keys: Vec<_> = files.iter().flat_map(|&file| constants(db, file)).collect();
    for &file in files {
        for (item, declaration) in item_tree(db, file).items() {
            if declaration.kind != ItemKind::Struct {
                continue;
            }
            let item = ItemId {
                project,
                file,
                item,
            };
            for (field, (index, _)) in (0u32..).zip(instance_fields(db, item)) {
                if body(db, file, BodyOwner::Value(item.item, index))
                    .root
                    .is_some()
                {
                    keys.push(ConstKey::Initializer { item, field });
                }
            }
        }
    }
    keys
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
