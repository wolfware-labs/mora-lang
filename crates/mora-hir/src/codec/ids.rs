//! Stable ordinals and their checked bindings to the current database.

use std::collections::HashSet;

use la_arena::RawIdx;
use mora_span::{Db, Project, SourceFile, Span, TextRange, TextSize};

use crate::{
    Body, BodyOwner, ExprId, ExtensionMemberId, ItemId, ItemIdx, ItemKind, LocalId, item_tree,
};

use super::{CodecError, Decoder, Encoder};

/// The live database's identities behind the standard library's wire ordinals.
pub struct StdIds<'db> {
    db: &'db dyn Db,
    project: Project,
    files: &'db [SourceFile],
}

impl<'db> StdIds<'db> {
    pub fn new(db: &'db dyn Db, project: Project) -> Result<Self, CodecError> {
        if !project.is_std(db) {
            return Err(CodecError::Invalid);
        }
        let files = project.files(db);
        let mut ids = HashSet::with_capacity(files.len());
        for &file in files {
            if !ids.insert(file.id(db)) {
                return Err(CodecError::Invalid);
            }
        }
        Ok(Self { db, project, files })
    }

    pub fn db(&self) -> &'db dyn Db {
        self.db
    }

    pub fn project(&self) -> Project {
        self.project
    }

    pub fn write_file(&self, writer: &mut Encoder, file: SourceFile) -> Result<(), CodecError> {
        let ordinal = self
            .files
            .iter()
            .position(|&candidate| candidate == file)
            .ok_or(CodecError::Invalid)?;
        writer.index(ordinal)
    }

    pub fn read_file(&self, reader: &mut Decoder<'_>) -> Result<SourceFile, CodecError> {
        self.files
            .get(reader.index()?)
            .copied()
            .ok_or(CodecError::Invalid)
    }

    pub fn write_span(&self, writer: &mut Encoder, span: Span) -> Result<(), CodecError> {
        let file = self
            .files
            .iter()
            .copied()
            .find(|file| file.id(self.db) == span.file)
            .ok_or(CodecError::Invalid)?;
        let start = u32::from(span.range.start());
        let end = u32::from(span.range.end());
        self.span(file, start, end)?;
        self.write_file(writer, file)?;
        writer.u32(start)?;
        writer.u32(end)
    }

    pub fn read_span(&self, reader: &mut Decoder<'_>) -> Result<Span, CodecError> {
        let file = self.read_file(reader)?;
        let start = reader.u32()?;
        let end = reader.u32()?;
        self.span(file, start, end)
    }

    fn span(&self, file: SourceFile, start: u32, end: u32) -> Result<Span, CodecError> {
        let start = TextSize::new(start);
        let end = TextSize::new(end);
        let text = file.text(self.db);
        if start > end
            || !text.is_char_boundary(usize::from(start))
            || !text.is_char_boundary(usize::from(end))
        {
            return Err(CodecError::Invalid);
        }
        Ok(Span::new(file.id(self.db), TextRange::new(start, end)))
    }

    pub fn item_kind(&self, item: ItemId) -> Result<ItemKind, CodecError> {
        if item.project != self.project || !self.files.contains(&item.file) {
            return Err(CodecError::Invalid);
        }
        let tree = item_tree(self.db, item.file);
        if crate::arena_index(item.item) >= tree.item_count() {
            return Err(CodecError::Invalid);
        }
        Ok(tree.item(item.item).kind)
    }

    pub fn write_item(&self, writer: &mut Encoder, item: ItemId) -> Result<(), CodecError> {
        self.item_kind(item)?;
        self.write_file(writer, item.file)?;
        writer.u32(item.item.into_raw().into())
    }

    pub fn read_item(&self, reader: &mut Decoder<'_>) -> Result<ItemId, CodecError> {
        let file = self.read_file(reader)?;
        let item = ItemIdx::from_raw(RawIdx::from_u32(reader.u32()?));
        let id = ItemId {
            project: self.project,
            file,
            item,
        };
        self.item_kind(id)?;
        Ok(id)
    }

    pub fn write_extension(
        &self,
        writer: &mut Encoder,
        id: ExtensionMemberId,
    ) -> Result<(), CodecError> {
        if id.project != self.project {
            return Err(CodecError::Invalid);
        }
        self.write_file(writer, id.file)?;
        self.extension(id.file, id.block, id.member)?;
        writer.u32(id.block)?;
        writer.u32(id.member)
    }

    pub fn read_extension(
        &self,
        reader: &mut Decoder<'_>,
    ) -> Result<ExtensionMemberId, CodecError> {
        let file = self.read_file(reader)?;
        let block = reader.u32()?;
        let member = reader.u32()?;
        self.extension(file, block, member)
    }

    fn extension(
        &self,
        file: SourceFile,
        block: u32,
        member: u32,
    ) -> Result<ExtensionMemberId, CodecError> {
        let tree = item_tree(self.db, file);
        let decl = tree
            .extensions()
            .get(block as usize)
            .ok_or(CodecError::Invalid)?;
        let index = member.checked_sub(1).ok_or(CodecError::Invalid)?;
        if index as usize >= decl.members.len() {
            return Err(CodecError::Invalid);
        }
        Ok(ExtensionMemberId {
            project: self.project,
            file,
            block,
            member,
        })
    }

    /// An owner is checked against the canonical live owner for the next record.
    pub fn write_owner(writer: &mut Encoder, owner: BodyOwner) -> Result<(), CodecError> {
        match owner {
            BodyOwner::TopLevel => writer.byte(0),
            BodyOwner::Item(item) => {
                writer.byte(1)?;
                writer.u32(item.into_raw().into())
            }
            BodyOwner::Value(item, value) => {
                writer.byte(2)?;
                writer.u32(item.into_raw().into())?;
                writer.u32(value)
            }
            BodyOwner::Member(item, member) => {
                writer.byte(3)?;
                writer.u32(item.into_raw().into())?;
                writer.u32(member)
            }
            BodyOwner::Extension(block, member) => {
                writer.byte(4)?;
                writer.u32(block)?;
                writer.u32(member)
            }
        }
    }

    pub fn read_owner(reader: &mut Decoder<'_>, expected: BodyOwner) -> Result<(), CodecError> {
        if Self::owner(reader)? == expected {
            Ok(())
        } else {
            Err(CodecError::Invalid)
        }
    }

    /// A reference to another owner, checked against this file's bodies.
    pub fn read_body_owner(
        &self,
        reader: &mut Decoder<'_>,
        file: SourceFile,
    ) -> Result<BodyOwner, CodecError> {
        let owner = Self::owner(reader)?;
        if crate::bodies::lowered(self.db, file, owner).is_none() {
            return Err(CodecError::Invalid);
        }
        Ok(owner)
    }

    fn owner(reader: &mut Decoder<'_>) -> Result<BodyOwner, CodecError> {
        let read_item = |reader: &mut Decoder<'_>| {
            reader
                .u32()
                .map(|value| ItemIdx::from_raw(RawIdx::from_u32(value)))
        };
        let owner = match reader.byte()? {
            0 => BodyOwner::TopLevel,
            1 => BodyOwner::Item(read_item(reader)?),
            2 => BodyOwner::Value(read_item(reader)?, reader.u32()?),
            3 => BodyOwner::Member(read_item(reader)?, reader.u32()?),
            4 => BodyOwner::Extension(reader.u32()?, reader.u32()?),
            _ => return Err(CodecError::Invalid),
        };
        Ok(owner)
    }

    pub fn write_expr(writer: &mut Encoder, body: &Body, expr: ExprId) -> Result<(), CodecError> {
        if crate::arena_index(expr) >= body.exprs.len() {
            return Err(CodecError::Invalid);
        }
        writer.u32(expr.into_raw().into())
    }

    pub fn read_expr(reader: &mut Decoder<'_>, body: &Body) -> Result<ExprId, CodecError> {
        let value = reader.u32()?;
        if value as usize >= body.exprs.len() {
            return Err(CodecError::Invalid);
        }
        Ok(ExprId::from_raw(RawIdx::from_u32(value)))
    }

    pub fn write_local(
        writer: &mut Encoder,
        body: &Body,
        local: LocalId,
    ) -> Result<(), CodecError> {
        if crate::arena_index(local) >= body.locals.len() {
            return Err(CodecError::Invalid);
        }
        writer.u32(local.into_raw().into())
    }

    pub fn read_local(reader: &mut Decoder<'_>, body: &Body) -> Result<LocalId, CodecError> {
        let value = reader.u32()?;
        if value as usize >= body.locals.len() {
            return Err(CodecError::Invalid);
        }
        Ok(LocalId::from_raw(RawIdx::from_u32(value)))
    }
}
