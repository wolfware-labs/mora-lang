//! The unwind tables and the debug information of an object (§13.7, D-169
//! to D-171): `.eh_frame` on Linux and macOS, written by this module, since
//! Cranelift's object writer has none for Mach-O and its CIE uses absolute
//! FDE pointers, which `ld64` refuses.

mod lines;
mod unwind;

use cranelift_codegen::gimli::write::{
    Address, Error as WriteError, Result as WriteResult, Writer,
};
use cranelift_codegen::gimli::{DwEhPe, LittleEndian, SectionId as DwarfSection, constants};
use cranelift_codegen::isa::TargetIsa;
use cranelift_object::object::write::{
    Object, Relocation, SectionId, StandardSection, Symbol, SymbolId, SymbolSection,
};
use cranelift_object::object::{
    BinaryFormat, File as ReadFile, Object as _, ObjectSection as _, RelocationEncoding,
    RelocationFlags, RelocationKind, SectionFlags, SectionKind, SymbolFlags, SymbolKind,
    SymbolScope, macho,
};
use mora_span::Db;

use super::cranelift_error;
use super::observer::Compiled;
use super::runtime::Files;
use crate::error::CodegenError;

/// The bytes of a section as `gimli` writes them, with the places that need
/// a relocation.
#[derive(Clone, Default)]
pub(super) struct Section {
    /// The bytes written, with a zero or the offset in each relocated field.
    data: Vec<u8>,
    /// The fields of `data` the linker fills in.
    relocs: Vec<Reloc>,
}

/// What a relocation refers to.
#[derive(Clone, Copy)]
enum Against {
    /// An index into the symbols the section is added with.
    Symbol(usize),
    /// Another DWARF section of the object, whose own bytes are what the
    /// field is an offset into.
    Section(DwarfSection),
}

/// An address in a section that the linker fills in.
#[derive(Clone)]
struct Reloc {
    /// Where the field starts in the section's bytes.
    offset: usize,
    /// The width of the field in bytes.
    size: u8,
    /// What the field's value is relative to.
    target: Against,
    /// The offset added to the target's address.
    addend: i64,
    /// Relative to the place, as `DW_EH_PE_pcrel` says.
    pcrel: bool,
}

impl Writer for Section {
    type Endian = LittleEndian;

    fn endian(&self) -> LittleEndian {
        LittleEndian
    }

    fn len(&self) -> usize {
        self.data.len()
    }

    fn write(&mut self, bytes: &[u8]) -> WriteResult<()> {
        self.data.extend_from_slice(bytes);
        Ok(())
    }

    fn write_at(&mut self, offset: usize, bytes: &[u8]) -> WriteResult<()> {
        let end = offset
            .checked_add(bytes.len())
            .ok_or(WriteError::LengthOutOfBounds)?;
        self.data
            .get_mut(offset..end)
            .ok_or(WriteError::LengthOutOfBounds)?
            .copy_from_slice(bytes);
        Ok(())
    }

    fn write_address(&mut self, address: Address, size: u8) -> WriteResult<()> {
        match address {
            Address::Constant(value) => self.write_udata(value, size),
            Address::Symbol { symbol, addend } => {
                self.relocs.push(Reloc {
                    offset: self.data.len(),
                    size,
                    target: Against::Symbol(symbol),
                    addend,
                    pcrel: false,
                });
                self.write_udata(0, size)
            }
        }
    }

    /// An offset into another DWARF section. The field holds it, and an ELF
    /// object also has a relocation, since its linker puts the sections of
    /// every object one after the other.
    fn write_offset(&mut self, val: usize, section: DwarfSection, size: u8) -> WriteResult<()> {
        self.relocs.push(Reloc {
            offset: self.data.len(),
            size,
            target: Against::Section(section),
            addend: i64::try_from(val).map_err(|_| WriteError::ValueTooLarge)?,
            pcrel: false,
        });
        self.write_udata(val as u64, size)
    }

    fn write_offset_at(
        &mut self,
        offset: usize,
        val: usize,
        section: DwarfSection,
        size: u8,
    ) -> WriteResult<()> {
        self.relocs.push(Reloc {
            offset,
            size,
            target: Against::Section(section),
            addend: i64::try_from(val).map_err(|_| WriteError::ValueTooLarge)?,
            pcrel: false,
        });
        self.write_udata_at(offset, val as u64, size)
    }

    fn write_eh_pointer(&mut self, address: Address, eh_pe: DwEhPe, size: u8) -> WriteResult<()> {
        let Address::Symbol { symbol, addend } = address else {
            return Err(WriteError::UnsupportedPointerEncoding(eh_pe));
        };
        match eh_pe.application() {
            constants::DW_EH_PE_absptr => self.write_address(address, size),
            constants::DW_EH_PE_pcrel => {
                let width = match eh_pe.format() {
                    constants::DW_EH_PE_sdata4 => 4,
                    constants::DW_EH_PE_sdata8 => 8,
                    _ => return Err(WriteError::UnsupportedPointerEncoding(eh_pe)),
                };
                self.relocs.push(Reloc {
                    offset: self.data.len(),
                    size: width,
                    target: Against::Symbol(symbol),
                    addend,
                    pcrel: true,
                });
                self.write_udata(0, width)
            }
            _ => Err(WriteError::UnsupportedPointerEncoding(eh_pe)),
        }
    }
}

/// What the tables are written from besides the functions: the target, the
/// database that names their files and the files of the program.
#[derive(Clone, Copy)]
pub(super) struct Inputs<'a> {
    /// The target the object is for.
    pub(super) isa: &'a dyn TargetIsa,
    /// The database the files' paths are read from.
    pub(super) db: &'a dyn Db,
    /// The files of the program.
    pub(super) files: &'a Files,
}

/// Adds the unwind tables and the line tables of `functions` to `object`,
/// which Cranelift's module finished. For an ELF or Mach-O object whose
/// functions carry unwind information it adds one `.eh_frame` (ELF) or
/// `__TEXT,__eh_frame` (Mach-O) with a CIE, an FDE for each function, in
/// order, and one for `__mora_main`; for one whose functions carry rows,
/// the DWARF sections of [`lines`]. `symbols` are the functions' symbols in
/// the same order.
///
/// # Errors
///
/// [`CodegenError::Cranelift`] when `gimli` or the object writer rejects
/// the tables.
pub(super) fn write(
    object: &mut Object<'static>,
    inputs: &Inputs<'_>,
    symbols: &[SymbolId],
    functions: &[Compiled],
) -> Result<(), CodegenError> {
    let Inputs { isa, db, files } = *inputs;
    let format = object.format();
    // Line tables come with unwind tables: a function has places only when
    // the object has both.
    let unwind = functions.iter().any(|function| function.unwind.is_some());
    let lines = functions.iter().any(|function| function.own.is_some());
    if !matches!(format, BinaryFormat::Elf | BinaryFormat::MachO) || !unwind {
        return Ok(());
    }
    // The code section's symbol follows the functions': an address in the
    // DWARF is against it, with the function's offset in it. The module puts
    // every function in the standard text section.
    let text = object.section_id(StandardSection::Text);
    // An address in a Mach-O object file is the section's address in it and
    // the offset (what a relocation against the section, which adds the
    // section's final address less its address here, expects the field to
    // hold); an ELF object's sections all start at 0.
    let base = if lines && format == BinaryFormat::MachO {
        macho_text_address(object)?
    } else {
        0
    };
    let offsets: Vec<u64> = symbols
        .iter()
        .map(|symbol| base + object.symbol(*symbol).value)
        .collect();
    let mut symbols = symbols.to_vec();
    symbols.push(object.section_symbol(text));
    let eh = unwind::eh_frame(isa, functions)?;
    let (segment, name, flags) = match format {
        BinaryFormat::MachO => ("__TEXT", "__eh_frame", Some(macho_eh_flags())),
        _ => ("", ".eh_frame", None),
    };
    let kind = SectionKind::ReadOnlyData;
    let id = add_section(object, segment, name, kind, flags, &eh, 3);
    add_relocations(object, id, &eh, &symbols, &[])?;
    if lines {
        let mut added = Vec::new();
        for (name, section) in lines::sections(db, files, isa, functions, &offsets)? {
            let (segment, object_name) = match format {
                // `.debug_info` is `__debug_info` in the segment `__DWARF`.
                BinaryFormat::MachO => ("__DWARF", format!("__{}", &name[1..])),
                _ => ("", name.to_owned()),
            };
            let kind = SectionKind::Debug;
            let id = add_section(object, segment, &object_name, kind, None, &section, 0);
            added.push((name, id, section));
        }
        // A DWARF section's offsets into the others are relocations in an ELF
        // object only.
        let sections: Vec<(&str, SectionId)> = if format == BinaryFormat::Elf {
            added.iter().map(|(name, id, _)| (*name, *id)).collect()
        } else {
            Vec::new()
        };
        for (_, id, section) in &added {
            add_relocations(object, *id, section, &symbols, &sections)?;
        }
    }
    Ok(())
}

/// The address `__text` has in `object`, a Mach-O object: the writer lays the
/// sections out one after the other from address 0, in the order they were
/// added, and does not say where it put one, so it is read from the object as
/// the writer writes it. That writes the object once more than the caller
/// does at the end; the sections added after this call come after `__text`
/// and do not move it.
///
/// # Errors
///
/// [`CodegenError::Cranelift`] when the object cannot be written or read, or
/// has no `__text`.
fn macho_text_address(object: &Object<'static>) -> Result<u64, CodegenError> {
    let bytes = object.write().map_err(cranelift_error)?;
    let file = ReadFile::parse(&*bytes).map_err(cranelift_error)?;
    file.section_by_name("__text")
        .map(|section| section.address())
        .ok_or_else(|| cranelift_error("the object has no `__text` section"))
}

/// `S_COALESCED`, `S_ATTR_NO_TOC`, `S_ATTR_STRIP_STATIC_SYMS` and
/// `S_ATTR_LIVE_SUPPORT`, the flags `__eh_frame` has in an object file.
fn macho_eh_flags() -> macho::SectionFlags {
    macho::S_COALESCED.to_flags()
        | macho::S_ATTR_NO_TOC
        | macho::S_ATTR_STRIP_STATIC_SYMS
        | macho::S_ATTR_LIVE_SUPPORT
}

/// Adds `section` to `object` as `segment,name` (`name` alone for ELF), with
/// aligned to `1 << align_log2`.
fn add_section(
    object: &mut Object<'static>,
    segment: &str,
    name: &str,
    kind: SectionKind,
    flags: Option<macho::SectionFlags>,
    section: &Section,
    align_log2: u32,
) -> SectionId {
    let id = object.add_section(segment.as_bytes().to_vec(), name.as_bytes().to_vec(), kind);
    if let Some(flags) = flags {
        object.section_mut(id).flags = SectionFlags::MachO {
            flags,
            reserved2: 0,
        };
    }
    object.set_section_data(id, section.data.clone(), 1 << align_log2);
    id
}

/// Adds the relocations of `section`, which is the object's section `id`:
/// against `symbols`, and against the DWARF sections `sections`, named by
/// their ELF names (none when an offset into another section needs no
/// relocation).
fn add_relocations(
    object: &mut Object<'static>,
    id: SectionId,
    section: &Section,
    symbols: &[SymbolId],
    sections: &[(&str, SectionId)],
) -> Result<(), CodegenError> {
    let mut anchor = None;
    for reloc in &section.relocs {
        let symbol = match reloc.target {
            Against::Symbol(index) => symbols[index],
            Against::Section(other) => {
                let Some((_, other)) = sections.iter().find(|(name, _)| *name == other.name())
                else {
                    continue;
                };
                object.section_symbol(*other)
            }
        };
        add_relocation(object, id, reloc, symbol, &mut anchor)?;
    }
    Ok(())
}

/// Adds `reloc`, which refers to `symbol`, to the section `id`. A
/// pc-relative field is the symbol's address less the field's own, which ELF
/// has as a relocation of its own and Mach-O writes as the symbol less a local
/// label at the start of the section (`anchor`, made when first needed), plus
/// what makes up the field's offset, as a clang object has it.
fn add_relocation(
    object: &mut Object<'static>,
    id: SectionId,
    reloc: &Reloc,
    symbol: SymbolId,
    anchor: &mut Option<SymbolId>,
) -> Result<(), CodegenError> {
    let flags = |kind| RelocationFlags::Generic {
        kind,
        encoding: RelocationEncoding::Generic,
        size: reloc.size * 8,
    };
    let offset = reloc.offset as u64;
    if !reloc.pcrel {
        let relocation = Relocation {
            offset,
            symbol,
            addend: reloc.addend,
            flags: flags(RelocationKind::Absolute),
        };
        return object
            .add_relocation(id, relocation)
            .map_err(cranelift_error);
    }
    if object.format() != BinaryFormat::MachO {
        let relocation = Relocation {
            offset,
            symbol,
            addend: reloc.addend,
            flags: flags(RelocationKind::Relative),
        };
        return object
            .add_relocation(id, relocation)
            .map_err(cranelift_error);
    }
    // `S - anchor + (A - offset)`: the section starts at the anchor.
    let anchor = *anchor.get_or_insert_with(|| {
        object.add_symbol(Symbol {
            name: b"ltmp_eh_frame".to_vec(),
            value: 0,
            size: 0,
            kind: SymbolKind::Data,
            scope: SymbolScope::Compilation,
            weak: false,
            section: SymbolSection::Section(id),
            flags: SymbolFlags::None,
        })
    });
    let relocation = Relocation {
        offset,
        symbol,
        addend: reloc.addend - reloc.offset as i64,
        flags: flags(RelocationKind::Absolute),
    };
    object
        .add_relocation_with_subtractor(id, relocation, Some(anchor))
        .map_err(cranelift_error)
}

#[cfg(test)]
mod tests {
    use cranelift_object::object::write::Object;
    use cranelift_object::object::{
        Architecture, BinaryFormat, Endianness, Object as _, ObjectSection as _, SectionKind,
    };

    use cranelift_codegen::gimli::write::{Address, Error as WriteError, Writer as _};
    use cranelift_codegen::gimli::{DwEhPe, SectionId as DwarfSection, constants};

    use super::{Against, Section, macho_text_address};

    /// An object whose `__text` follows two sections that take room, so its
    /// address is not 0.
    fn macho_object(architecture: Architecture) -> Object<'static> {
        let mut object = Object::new(BinaryFormat::MachO, architecture, Endianness::Little);
        let data = object.add_section(b"__DATA".to_vec(), b"__data".to_vec(), SectionKind::Data);
        object.set_section_data(data, vec![1; 24], 8);
        let constants = object.add_section(
            b"__TEXT".to_vec(),
            b"__const".to_vec(),
            SectionKind::ReadOnlyData,
        );
        object.set_section_data(constants, vec![2; 5], 1);
        let text = object.add_section(b"__TEXT".to_vec(), b"__text".to_vec(), SectionKind::Text);
        object.set_section_data(text, vec![0xc3; 16], 16);
        object
    }

    #[test]
    fn an_elf_object_without_unwind_information_omits_the_frame_table() {
        let db = mora_hir::test_support::TestDb::default();
        let files = super::Files::of(&db, []);
        let isa = crate::cranelift::isa(
            &crate::test_util::x86_64(),
            crate::test_util::CHECKED_SETTINGS,
            true,
        )
        .unwrap();
        let inputs = super::Inputs {
            isa: &*isa,
            db: &db,
            files: &files,
        };
        let mut object = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
        super::write(&mut object, &inputs, &[], &[]).unwrap();
        let bytes = object.write().unwrap();
        let file = cranelift_object::object::File::parse(&*bytes).unwrap();
        assert!(file.section_by_name(".eh_frame").is_none());
    }

    #[test]
    fn the_text_address_is_what_the_object_reader_gives() {
        for architecture in [Architecture::Aarch64, Architecture::X86_64] {
            let object = macho_object(architecture);
            let bytes = object.write().unwrap();
            let file = cranelift_object::object::File::parse(&*bytes).unwrap();
            let read = file.section_by_name("__text").unwrap().address();
            assert_ne!(read, 0, "{architecture:?}");
            assert_eq!(
                macho_text_address(&object).unwrap(),
                read,
                "{architecture:?}"
            );
        }
    }

    /// A symbol address that `write_eh_pointer` is asked to write.
    const SYMBOL: Address = Address::Symbol {
        symbol: 3,
        addend: 40,
    };

    #[test]
    fn a_constant_address_is_written_as_its_value() {
        let mut section = Section::default();
        section.write_address(Address::Constant(0x1234), 4).unwrap();
        assert_eq!(section.data, [0x34, 0x12, 0, 0]);
        assert!(section.relocs.is_empty());
    }

    #[test]
    fn an_offset_written_in_place_is_a_relocation_with_its_value_as_addend() {
        let mut section = Section::default();
        section.write(&[0xff; 8]).unwrap();
        section
            .write_offset_at(4, 0x10, DwarfSection::DebugAbbrev, 4)
            .unwrap();
        assert_eq!(section.data, [0xff, 0xff, 0xff, 0xff, 0x10, 0, 0, 0]);
        let [reloc] = section.relocs.as_slice() else {
            unreachable!("one relocation")
        };
        assert_eq!((reloc.offset, reloc.size, reloc.addend), (4, 4, 0x10));
        assert!(matches!(
            reloc.target,
            Against::Section(DwarfSection::DebugAbbrev)
        ));
        assert!(!reloc.pcrel);
    }

    #[test]
    fn an_offset_too_large_for_an_addend_is_refused() {
        let mut section = Section::default();
        let refused = section.write_offset(usize::MAX, DwarfSection::DebugLine, 8);
        assert_eq!(refused, Err(WriteError::ValueTooLarge));
        let mut section = Section::default();
        section.write(&[0; 4]).unwrap();
        let refused = section.write_offset_at(0, usize::MAX, DwarfSection::DebugLine, 4);
        assert_eq!(refused, Err(WriteError::ValueTooLarge));
    }

    #[test]
    fn an_eh_pointer_is_a_symbol_address_of_a_supported_encoding() {
        let pcrel = |format: DwEhPe| DwEhPe(constants::DW_EH_PE_pcrel.0 | format.0);
        let mut section = Section::default();
        section
            .write_eh_pointer(SYMBOL, constants::DW_EH_PE_absptr, 8)
            .unwrap();
        section
            .write_eh_pointer(SYMBOL, pcrel(constants::DW_EH_PE_sdata8), 8)
            .unwrap();
        let pcrels: Vec<(u8, bool)> = section.relocs.iter().map(|r| (r.size, r.pcrel)).collect();
        assert_eq!(pcrels, [(8, false), (8, true)]);
        // A constant, another format and another application are refused.
        let refused = [
            section.write_eh_pointer(Address::Constant(1), constants::DW_EH_PE_absptr, 8),
            section.write_eh_pointer(SYMBOL, pcrel(constants::DW_EH_PE_udata2), 8),
            section.write_eh_pointer(SYMBOL, constants::DW_EH_PE_datarel, 8),
        ];
        for result in refused {
            assert!(
                matches!(result, Err(WriteError::UnsupportedPointerEncoding(_))),
                "{result:?}"
            );
        }
    }
}
