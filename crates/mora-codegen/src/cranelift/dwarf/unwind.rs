//! The `.eh_frame` of an object: one CIE and an FDE for each function, from
//! the System V unwind information Cranelift made for it.

use cranelift_codegen::gimli::write::{Address, EhFrame, FrameTable};
use cranelift_codegen::gimli::{DwEhPe, constants};
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::isa::unwind::UnwindInfo;

use super::Section;
use crate::cranelift::cranelift_error;
use crate::cranelift::observer::Compiled;
use crate::error::CodegenError;

/// The section for `functions`, whose FDE addresses are pc-relative signed
/// 32-bit values, as clang writes them: Cranelift's CIE says absolute
/// pointers, which the linker of macOS refuses.
///
/// # Errors
///
/// [`CodegenError::Cranelift`] when the ISA has no System V CIE, a function
/// lacks System V unwind information, or `gimli` cannot write the table.
pub(super) fn eh_frame(
    isa: &dyn TargetIsa,
    functions: &[Compiled],
) -> Result<Section, CodegenError> {
    let mut cie = isa
        .create_systemv_cie()
        .ok_or_else(|| cranelift_error("the target has no System V unwind information"))?;
    cie.fde_address_encoding = DwEhPe(constants::DW_EH_PE_pcrel.0 | constants::DW_EH_PE_sdata4.0);
    let mut table = FrameTable::default();
    let cie = table.add_cie(cie);
    for (index, function) in functions.iter().enumerate() {
        let Some(UnwindInfo::SystemV(info)) = &function.unwind else {
            return Err(cranelift_error(
                "a function has no System V unwind information",
            ));
        };
        table.add_fde(
            cie,
            info.to_fde(Address::Symbol {
                symbol: index,
                addend: 0,
            }),
        );
    }
    let mut section = EhFrame(Section::default());
    table
        .write_eh_frame(&mut section)
        .map_err(cranelift_error)?;
    Ok(section.0)
}

#[cfg(test)]
mod tests {
    use gimli::{
        BaseAddresses, CieOrFde, EhFrame, EndianSlice, LittleEndian, UnwindSection, constants,
    };
    use mora_target::Target;
    use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget, SymbolKind};

    use crate::cranelift::observer::Compiled;

    use crate::test_util::{CHECKED_SETTINGS, object_of};

    /// A program of two functions and the entry point, which `__mora_main`
    /// calls.
    const PROGRAM: &str = "F(): int => 1;\nMain(): int { return F(); }\n";

    /// The targets with unwind tables: ELF and Mach-O.
    const WITH_TABLES: [&str; 5] = [
        "x86_64-linux",
        "aarch64-linux",
        "riscv64gc-linux",
        "aarch64-macos",
        "x86_64-macos",
    ];

    fn eh_section<'a>(file: &'a object::File<'a>) -> Option<object::Section<'a, 'a>> {
        if file.format() == object::BinaryFormat::MachO {
            file.sections()
                .find(|s| s.name() == Ok("__eh_frame") && s.segment_name() == Ok(Some("__TEXT")))
        } else {
            file.sections().find(|s| s.name() == Ok(".eh_frame"))
        }
    }

    /// The functions the object defines in its code section.
    fn functions<'a>(file: &'a object::File<'a>) -> Vec<&'a str> {
        file.symbols()
            .filter(|symbol| symbol.is_definition() && symbol.kind() == SymbolKind::Text)
            .filter_map(|symbol| symbol.name().ok())
            .collect()
    }

    #[test]
    fn an_object_holds_one_fde_for_each_function_and_one_for_the_entry() {
        for name in WITH_TABLES {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of(PROGRAM, &target, CHECKED_SETTINGS);
            let file = object::File::parse(&*bytes).unwrap();
            let section = eh_section(&file).unwrap_or_else(|| panic!("{name}: no unwind table"));
            let data = section.data().unwrap();
            let eh = EhFrame::new(data, LittleEndian);
            let bases = BaseAddresses::default().set_eh_frame(0);
            let mut entries = eh.entries(&bases);
            let (mut cies, mut fdes) = (0, 0);
            while let Some(entry) = entries.next().unwrap() {
                match entry {
                    CieOrFde::Cie(_) => cies += 1,
                    CieOrFde::Fde(_) => fdes += 1,
                }
            }
            // The program's two functions and `__mora_main`.
            assert_eq!(functions(&file).len(), 3, "{name}: {:?}", functions(&file));
            assert_eq!((cies, fdes), (1, 3), "{name}");
        }
    }

    #[test]
    fn each_fde_points_at_its_function_through_a_relocation_against_its_symbol() {
        for name in WITH_TABLES {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of(PROGRAM, &target, CHECKED_SETTINGS);
            let file = object::File::parse(&*bytes).unwrap();
            let section = eh_section(&file).unwrap();
            // One relocation for each function, each against a different
            // one of the functions the object defines.
            let defined: Vec<RelocationTarget> = file
                .symbols()
                .filter(|symbol| symbol.is_definition() && symbol.kind() == SymbolKind::Text)
                .map(|symbol| RelocationTarget::Symbol(symbol.index()))
                .collect();
            let targets: Vec<RelocationTarget> = section
                .relocations()
                .map(|(_, relocation)| relocation.target())
                .collect();
            assert_eq!(targets.len(), defined.len(), "{name}: {targets:?}");
            assert!(
                defined.iter().all(|symbol| targets.contains(symbol)),
                "{name}: {targets:?} lacks one of {defined:?}"
            );
        }
    }

    #[test]
    fn macho_fde_pointers_resolve_to_their_function_addresses() {
        for name in ["aarch64-macos", "x86_64-macos"] {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of(PROGRAM, &target, CHECKED_SETTINGS);
            let file = object::File::parse(&*bytes).unwrap();
            let section = eh_section(&file).unwrap();
            let object::SectionFlags::MachO { flags, .. } = section.flags() else {
                panic!("{name}: expected Mach-O section flags");
            };
            assert_eq!(flags.0, 0x6800_000b, "{name}");
            let data = section.data().unwrap();
            let mut count = 0;
            for (offset, relocation) in section.relocations() {
                let anchor = file
                    .symbol_by_index(relocation.subtractor().unwrap())
                    .unwrap();
                assert_eq!(anchor.section_index(), Some(section.index()));
                let RelocationTarget::Symbol(index) = relocation.target() else {
                    panic!("{name}: expected a function symbol");
                };
                let function = file.symbol_by_index(index).unwrap();
                assert_eq!(function.kind(), SymbolKind::Text);
                let at = usize::try_from(offset).unwrap();
                let field = i32::from_le_bytes(data[at..at + 4].try_into().unwrap());
                let displacement = i128::from(function.address()) - i128::from(anchor.address())
                    + i128::from(field);
                let place = i128::from(section.address() + offset);
                assert_eq!(
                    place + displacement,
                    i128::from(function.address()),
                    "{name}"
                );
                count += 1;
            }
            assert_eq!(count, 3, "{name}");
        }
    }

    #[test]
    fn fde_addresses_are_pc_relative_signed_32_bit_values_on_every_format() {
        // ld64 refuses the absolute pointers Cranelift's own CIE writes
        // (`unsupported FDE pointer encoding 0x00`).
        for name in WITH_TABLES {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of(PROGRAM, &target, CHECKED_SETTINGS);
            let file = object::File::parse(&*bytes).unwrap();
            let data = eh_section(&file).unwrap().data().unwrap();
            let eh = EhFrame::new(data, LittleEndian);
            let bases = BaseAddresses::default().set_eh_frame(0);
            let mut entries = eh.entries(&bases);
            let mut seen = 0;
            while let Some(entry) = entries.next().unwrap() {
                if let CieOrFde::Cie(cie) = entry {
                    seen += 1;
                    assert_eq!(
                        cie.fde_address_encoding(),
                        Some(constants::DwEhPe(
                            constants::DW_EH_PE_pcrel.0 | constants::DW_EH_PE_sdata4.0
                        )),
                        "{name}"
                    );
                }
            }
            assert_eq!(seen, 1, "{name}");
            let _ = EndianSlice::new(&[], LittleEndian);
        }
    }

    #[test]
    fn a_function_without_unwind_information_is_an_error() {
        let target = Target::builtin("x86_64-linux").unwrap();
        let isa = crate::cranelift::isa(&target, CHECKED_SETTINGS, true).unwrap();
        let function = Compiled {
            id: cranelift_module::FuncId::from_u32(0),
            symbol: "f".to_owned(),
            size: 0,
            unwind: None,
            own: None,
            rows: Vec::new(),
        };
        let error = super::eh_frame(&*isa, &[function]).err().unwrap();
        assert_eq!(
            error.to_string(),
            "code generation failed: a function has no System V unwind information"
        );
    }

    #[test]
    fn a_windows_object_has_no_unwind_table() {
        for name in ["x86_64-windows", "aarch64-windows"] {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of(PROGRAM, &target, CHECKED_SETTINGS);
            let file = object::File::parse(&*bytes).unwrap();
            assert!(eh_section(&file).is_none(), "{name}");
        }
    }
}
