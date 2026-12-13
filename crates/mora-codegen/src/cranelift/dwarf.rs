//! The unwind tables and the debug information of an object (§13.7, D-169
//! to D-171): `.eh_frame` on Linux and macOS, written by this module, since
//! Cranelift's object writer has none for Mach-O and its CIE uses absolute
//! FDE pointers, which `ld64` refuses.

mod unwind;

use cranelift_codegen::gimli::write::{
    Address, Error as WriteError, Result as WriteResult, Writer,
};
use cranelift_codegen::gimli::{DwEhPe, LittleEndian, constants};
use cranelift_codegen::isa::TargetIsa;
use cranelift_object::object::write::{
    Object, Relocation, SectionId, Symbol, SymbolId, SymbolSection,
};
use cranelift_object::object::{
    BinaryFormat, RelocationEncoding, RelocationFlags, RelocationKind, SectionFlags, SectionKind,
    SymbolFlags, SymbolKind, SymbolScope, macho,
};

use super::cranelift_error;
use super::observer::Compiled;
use crate::error::CodegenError;

/// The bytes of a section as `gimli` writes them, with the places that need
/// a relocation.
#[derive(Clone, Default)]
pub(super) struct Section {
    data: Vec<u8>,
    relocs: Vec<Reloc>,
}

/// An address in a section that the linker fills in.
#[derive(Clone)]
struct Reloc {
    offset: usize,
    /// The width of the field in bytes.
    size: u8,
    /// An index into the symbols the section is added with.
    symbol: usize,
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
                    symbol,
                    addend,
                    pcrel: false,
                });
                self.write_udata(0, size)
            }
        }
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
                    symbol,
                    addend,
                    pcrel: true,
                });
                self.write_udata(0, width)
            }
            _ => Err(WriteError::UnsupportedPointerEncoding(eh_pe)),
        }
    }
}

/// Adds the unwind tables of `functions` to `object`, which Cranelift's
/// module finished: for an ELF or Mach-O object whose functions carry
/// unwind information, one `.eh_frame` (ELF) or `__TEXT,__eh_frame`
/// (Mach-O) with a CIE, an FDE for each function, in order, and one for
/// `__mora_main`. `symbols` are the functions' symbols in the same order.
///
/// # Errors
///
/// [`CodegenError::Cranelift`] when `gimli` or the object writer rejects
/// the table.
pub(super) fn write(
    object: &mut Object<'static>,
    isa: &dyn TargetIsa,
    symbols: &[SymbolId],
    functions: &[Compiled],
) -> Result<(), CodegenError> {
    let format = object.format();
    if !matches!(format, BinaryFormat::Elf | BinaryFormat::MachO)
        || functions.iter().all(|function| function.unwind.is_none())
    {
        return Ok(());
    }
    let eh = unwind::eh_frame(isa, functions)?;
    let (segment, name, flags) = match format {
        BinaryFormat::MachO => ("__TEXT", "__eh_frame", Some(macho_eh_flags())),
        _ => ("", ".eh_frame", None),
    };
    add_section(
        object,
        segment,
        name,
        SectionKind::ReadOnlyData,
        flags,
        &eh,
        symbols,
        3,
    )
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
/// its relocations against `symbols`, aligned to `1 << align_log2`.
#[expect(clippy::too_many_arguments, reason = "the parts of one object section")]
fn add_section(
    object: &mut Object<'static>,
    segment: &str,
    name: &str,
    kind: SectionKind,
    flags: Option<macho::SectionFlags>,
    section: &Section,
    symbols: &[SymbolId],
    align_log2: u32,
) -> Result<(), CodegenError> {
    let id = object.add_section(segment.as_bytes().to_vec(), name.as_bytes().to_vec(), kind);
    if let Some(flags) = flags {
        object.section_mut(id).flags = SectionFlags::MachO {
            flags,
            reserved2: 0,
        };
    }
    object.set_section_data(id, section.data.clone(), 1 << align_log2);
    let mut anchor = None;
    for reloc in &section.relocs {
        add_relocation(object, id, reloc, symbols[reloc.symbol], &mut anchor)?;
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
