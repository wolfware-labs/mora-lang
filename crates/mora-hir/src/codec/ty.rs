//! Stable type tags for the standard library codec.

use crate::{Construct, ItemId, ItemKind, LibraryRowId, Primitive, TupleElem, Ty, Unsupported};

use super::{CodecError, Decoder, Encoder, StdIds};

const MAX_TYPE_DEPTH: u8 = 32;

// The tag numbers form part of the wire format, independently of enum order.
macro_rules! primitives {
    ($($tag:literal => $primitive:ident),+ $(,)?) => {
        pub fn write_primitive(writer: &mut Encoder, primitive: Primitive) -> Result<(), CodecError> {
            writer.byte(match primitive {
                $(Primitive::$primitive => $tag,)+
            })
        }

        pub fn read_primitive(reader: &mut Decoder<'_>) -> Result<Primitive, CodecError> {
            match reader.byte()? {
                $($tag => Ok(Primitive::$primitive),)+
                _ => Err(CodecError::Invalid),
            }
        }
    };
}

primitives! {
    0 => Bool, 1 => Byte, 2 => SByte, 3 => Short, 4 => UShort, 5 => Int, 6 => UInt,
    7 => Long, 8 => ULong, 9 => NInt, 10 => NUInt, 11 => Float, 12 => Double, 13 => Char,
}

impl StdIds<'_> {
    pub fn write_type(&self, writer: &mut Encoder, ty: &Ty) -> Result<(), CodecError> {
        self.write_type_at(writer, ty, 1)
    }

    fn write_type_at(&self, writer: &mut Encoder, ty: &Ty, depth: u8) -> Result<(), CodecError> {
        if depth > MAX_TYPE_DEPTH {
            return Err(CodecError::Limit);
        }
        match ty {
            Ty::Primitive(primitive) => {
                writer.byte(0)?;
                write_primitive(writer, *primitive)
            }
            Ty::String => writer.byte(1),
            Ty::Tuple(elems) => {
                writer.byte(2)?;
                writer.sequence(elems, |writer, elem| {
                    writer.optional(elem.name.as_deref(), Encoder::text)?;
                    self.write_type_at(writer, &elem.ty, depth + 1)
                })
            }
            Ty::Struct(item) => {
                self.check_type_item(Some(*item), Some(ItemKind::Struct))?;
                writer.byte(3)?;
                self.write_item(writer, *item)
            }
            Ty::Unsupported(unsupported) => {
                self.check_type_item(unsupported.item, kind_of(unsupported.construct))?;
                writer.byte(4)?;
                write_construct(writer, unsupported.construct)?;
                writer.optional(unsupported.item, |writer, item| {
                    self.write_item(writer, item)
                })?;
                writer.sequence(&unsupported.parts, |writer, ty| {
                    self.write_type_at(writer, ty, depth + 1)
                })
            }
            Ty::Error => writer.byte(5),
            Ty::Never => writer.byte(6),
        }
    }

    pub fn read_type(&self, reader: &mut Decoder<'_>) -> Result<Ty, CodecError> {
        self.read_type_at(reader, 1)
    }

    fn read_type_at(&self, reader: &mut Decoder<'_>, depth: u8) -> Result<Ty, CodecError> {
        if depth > MAX_TYPE_DEPTH {
            return Err(CodecError::Limit);
        }
        match reader.byte()? {
            0 => read_primitive(reader).map(Ty::Primitive),
            1 => Ok(Ty::String),
            2 => reader
                .sequence(2, |reader| {
                    let name = reader.optional(|reader| reader.text().map(str::to_owned))?;
                    let ty = self.read_type_at(reader, depth + 1)?;
                    Ok(TupleElem { name, ty })
                })
                .map(Ty::Tuple),
            3 => {
                let item = self.read_item(reader)?;
                self.check_type_item(Some(item), Some(ItemKind::Struct))?;
                Ok(Ty::Struct(item))
            }
            4 => {
                let construct = read_construct(reader)?;
                let item = reader.optional(|reader| self.read_item(reader))?;
                self.check_type_item(item, kind_of(construct))?;
                let parts = reader.sequence(1, |reader| self.read_type_at(reader, depth + 1))?;
                Ok(Ty::Unsupported(Unsupported {
                    construct,
                    item,
                    parts,
                }))
            }
            5 => Ok(Ty::Error),
            6 => Ok(Ty::Never),
            _ => Err(CodecError::Invalid),
        }
    }

    fn check_type_item(
        &self,
        item: Option<ItemId>,
        expected: Option<ItemKind>,
    ) -> Result<(), CodecError> {
        if item.map(|item| self.item_kind(item)).transpose()? != expected {
            return Err(CodecError::Invalid);
        }
        Ok(())
    }
}

fn kind_of(construct: Construct) -> Option<ItemKind> {
    match construct {
        Construct::Generic => Some(ItemKind::Struct),
        Construct::Class => Some(ItemKind::Class),
        Construct::Union => Some(ItemKind::Union),
        Construct::Enum => Some(ItemKind::Enum),
        Construct::Interface => Some(ItemKind::Interface),
        Construct::TypeParam
        | Construct::Array
        | Construct::Optional
        | Construct::Function
        | Construct::Weak
        | Construct::Any
        | Construct::Splice
        | Construct::External(_) => None,
    }
}

fn write_construct(writer: &mut Encoder, construct: Construct) -> Result<(), CodecError> {
    writer.byte(match construct {
        Construct::TypeParam => 0,
        Construct::Generic => 1,
        Construct::Class => 2,
        Construct::Union => 3,
        Construct::Enum => 4,
        Construct::Interface => 5,
        Construct::Array => 6,
        Construct::Optional => 7,
        Construct::Function => 8,
        Construct::Weak => 9,
        Construct::Any => 10,
        Construct::Splice => 11,
        Construct::External(_) => 12,
    })?;
    if let Construct::External(row) = construct {
        writer.text(row.row().path)?;
    }
    Ok(())
}

fn read_construct(reader: &mut Decoder<'_>) -> Result<Construct, CodecError> {
    match reader.byte()? {
        0 => Ok(Construct::TypeParam),
        1 => Ok(Construct::Generic),
        2 => Ok(Construct::Class),
        3 => Ok(Construct::Union),
        4 => Ok(Construct::Enum),
        5 => Ok(Construct::Interface),
        6 => Ok(Construct::Array),
        7 => Ok(Construct::Optional),
        8 => Ok(Construct::Function),
        9 => Ok(Construct::Weak),
        10 => Ok(Construct::Any),
        11 => Ok(Construct::Splice),
        12 => LibraryRowId::named(reader.text()?)
            .map(Construct::External)
            .ok_or(CodecError::Invalid),
        _ => Err(CodecError::Invalid),
    }
}
