//! The DWARF of an object: one compile unit with a subprogram for each
//! function, and a line program that has a sequence for each, from the rows
//! the lowering's source locations gave (§13.7, D-170).
//!
//! The compile unit names the first function's file and has the constant
//! comp dir `.` (D-119): `ld64` writes the debug map `dsymutil` needs only
//! for a unit that has one, and no checkout path may reach the object.
//! Every address is written against the section that holds the code with
//! the function's offset in it, as clang does, so that a reader that applies
//! no relocation (the `backtrace` crate reading the unlinked object through
//! the debug map, `dsymutil`) finds each function where it is.

use cranelift_codegen::gimli::write::{
    Address, AttributeValue, DwarfUnit, LineProgram, LineString, Sections,
};
use cranelift_codegen::gimli::{Encoding, Format, LineEncoding, constants};
use cranelift_codegen::isa::TargetIsa;
use mora_span::{Db, SourceFile};

use super::Section;
use crate::cranelift::cranelift_error;
use crate::cranelift::observer::{Compiled, Location};
use crate::cranelift::runtime::Files;
use crate::error::CodegenError;

/// The comp dir of every compile unit.
const COMP_DIR: &str = ".";

/// The DWARF version written.
const VERSION: u16 = 4;

/// The sections of the DWARF of `functions`, by name (`.debug_info`, ...),
/// the empty ones left out; `offsets` are the functions' offsets in the code
/// section, and the symbol after theirs, `functions.len()`, is the section's.
/// A function with no line table is not described.
///
/// # Errors
///
/// [`CodegenError::Cranelift`] when `gimli` cannot write the DWARF.
pub(super) fn sections(
    db: &dyn Db,
    files: &Files,
    isa: &dyn TargetIsa,
    functions: &[Compiled],
    offsets: &[u64],
) -> Result<Vec<(&'static str, Section)>, CodegenError> {
    // The functions with a place of their own and rows: each with its index
    // in `functions` and the place it is declared at.
    let described: Vec<(usize, &Compiled, Location)> = functions
        .iter()
        .enumerate()
        .filter_map(|(index, function)| {
            let own = function.own.filter(|_| !function.rows.is_empty())?;
            Some((index, function, own))
        })
        .collect();
    // `write` asks for line tables only when a function has places.
    let &(_, _, first) = described
        .first()
        .ok_or_else(|| cranelift_error(NO_PLACES))?;
    // An address `extra` bytes into function `index`: against the code
    // section, with the function's offset in it.
    let address = |index: usize, extra: i64| Address::Symbol {
        symbol: functions.len(),
        // An offset in the code section is below 2^32 (a section's size is a
        // `u32` in the object formats written), so it fits an `i64`; the
        // saturation only keeps the addition from overflowing.
        addend: i64::try_from(offsets[index])
            .unwrap_or(i64::MAX)
            .saturating_add(extra),
    };
    let encoding = Encoding {
        format: Format::Dwarf32,
        version: VERSION,
        address_size: isa.pointer_bytes(),
    };
    let mut dwarf = DwarfUnit::new(encoding);
    let path_of = |file: SourceFile| files.name(db, file).into_bytes();
    let first_file = first.file;
    let working = LineString::new(COMP_DIR, encoding, &mut dwarf.line_strings);
    let source = LineString::new(path_of(first_file), encoding, &mut dwarf.line_strings);
    dwarf.unit.line_program = LineProgram::new(
        encoding,
        LineEncoding::default(),
        working,
        None,
        source,
        None,
    );
    let mut files = Vec::new();
    let directory = dwarf.unit.line_program.default_directory();
    let mut file_id = |dwarf: &mut DwarfUnit, file: SourceFile| {
        if let Some((_, id)) = files.iter().find(|(known, _)| *known == file) {
            return *id;
        }
        let name = LineString::new(path_of(file), encoding, &mut dwarf.line_strings);
        let id = dwarf.unit.line_program.add_file(name, directory, None);
        files.push((file, id));
        id
    };
    for &(index, function, _) in &described {
        let ids: Vec<_> = function
            .rows
            .iter()
            .map(|row| file_id(&mut dwarf, row.location.file))
            .collect();
        let program = &mut dwarf.unit.line_program;
        program.begin_sequence(Some(address(index, 0)));
        for (row, id) in function.rows.iter().zip(ids) {
            let line = program.row();
            line.file = id;
            line.line = u64::from(row.location.line);
            line.column = u64::from(row.location.column);
            line.address_offset = u64::from(row.offset);
            line.is_statement = true;
            program.generate_row();
        }
        program.end_sequence(u64::from(function.size));
    }

    let root = dwarf.unit.root();
    let string = |text: &str| AttributeValue::String(text.as_bytes().to_vec());
    let die = dwarf.unit.get_mut(root);
    die.set(constants::DW_AT_producer, string("mora"));
    die.set(
        constants::DW_AT_name,
        AttributeValue::String(path_of(first_file)),
    );
    die.set(constants::DW_AT_comp_dir, string(COMP_DIR));
    for &(index, function, own) in &described {
        let (name, linkage) = (mora_name(&function.symbol), function.symbol.as_str());
        let declared = file_id(&mut dwarf, own.file);
        let subprogram = dwarf.unit.add(root, constants::DW_TAG_subprogram);
        let die = dwarf.unit.get_mut(subprogram);
        die.set(constants::DW_AT_name, string(&name));
        die.set(constants::DW_AT_linkage_name, string(linkage));
        die.set(
            constants::DW_AT_low_pc,
            AttributeValue::Address(address(index, 0)),
        );
        die.set(
            constants::DW_AT_high_pc,
            AttributeValue::Udata(u64::from(function.size)),
        );
        die.set(
            constants::DW_AT_decl_file,
            AttributeValue::FileIndex(Some(declared)),
        );
        die.set(
            constants::DW_AT_decl_line,
            AttributeValue::Udata(u64::from(own.line)),
        );
    }

    let mut written = Sections::new(Section::default());
    dwarf.write(&mut written).map_err(cranelift_error)?;
    let mut out = Vec::new();
    written.for_each(|id, section| -> Result<(), CodegenError> {
        if !section.data.is_empty() {
            out.push((id.name(), section.clone()));
        }
        Ok(())
    })?;
    Ok(out)
}

/// Why no section is written: no function has a place.
const NO_PLACES: &str = "no function has a place for the line tables";

/// The name of the function with the symbol `symbol`, as people read it
/// (`UsersApi.Program.Main`), or the symbol itself when it is not one.
fn mora_name(symbol: &str) -> String {
    mora_rt_core::symbol::demangle(symbol.as_bytes())
        .map_or_else(|| symbol.to_owned(), |name| name.to_string())
}

#[cfg(test)]
mod tests {
    use gimli::AttributeValue::{self, FileIndex};
    use gimli::ColumnType::Column;
    use gimli::{EndianSlice, LittleEndian, constants};
    use mora_target::Target;
    use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget, SymbolKind};

    use crate::Settings;
    use crate::test_util::{CHECKED_SETTINGS, object_of, object_of_clashing_files};

    /// The settings of a profile with line tables.
    const WITH_LINES: Settings = Settings {
        line_tables: true,
        ..CHECKED_SETTINGS
    };

    /// `F` adds its arguments, on the first line; `Main` calls it, on the
    /// second.
    const TEXT: &str =
        "F(move a: int, move b: int): int => a + b;\nMain(): int { return F(1, 2); }\n";

    /// The targets that carry DWARF: ELF and Mach-O.
    const TARGETS: [&str; 4] = [
        "x86_64-linux",
        "aarch64-linux",
        "aarch64-macos",
        "x86_64-macos",
    ];

    /// The data of the section `name` (as ELF spells it) of `file`, or
    /// of `__<name>` in Mach-O.
    fn section<'a>(file: &'a object::File<'a>, name: &str) -> Option<object::Section<'a, 'a>> {
        if file.format() == object::BinaryFormat::MachO {
            let name = format!("__{}", &name[1..]);
            file.sections()
                .find(|s| s.name() == Ok(&name) && s.segment_name() == Ok(Some("__DWARF")))
        } else {
            file.sections().find(|s| s.name() == Ok(name))
        }
    }

    fn debug_sections(file: &object::File<'_>) -> Vec<String> {
        file.sections()
            .filter_map(|section| section.name().ok().map(str::to_owned))
            .filter(|name| name.contains("debug"))
            .collect()
    }

    /// A file of the standard library is named `<std>/` and its path, which
    /// no file of a project can be, so the library's `src/Console.mr` and the
    /// project's are two files of the line program, and a function of the
    /// library is declared in the first.
    #[test]
    fn a_library_file_has_a_name_no_project_file_can_have() {
        let target = Target::builtin("x86_64-linux").unwrap();
        let bytes = object_of_clashing_files(&target, WITH_LINES);
        let file = object::File::parse(&*bytes).unwrap();
        let dwarf = read(&file);
        let files: std::collections::BTreeSet<&str> = dwarf
            .sequences
            .iter()
            .flatten()
            .map(|row| row.1.as_str())
            .collect();
        assert!(files.contains("src/Console.mr"), "{files:?}");
        assert!(files.contains("<std>/src/Console.mr"), "{files:?}");
        assert!(files.contains("src/Program.mr"), "{files:?}");
        let declared: Vec<(&str, &str)> = dwarf
            .declared
            .iter()
            .map(|(name, path)| (name.as_str(), path.as_str()))
            .collect();
        let of = |name: &str| {
            declared
                .iter()
                .find(|(function, _)| function.contains(name))
        };
        assert_eq!(
            of("One").map(|d| d.1),
            Some("<std>/src/Console.mr"),
            "{declared:?}"
        );
        assert_eq!(
            of("Two").map(|d| d.1),
            Some("src/Console.mr"),
            "{declared:?}"
        );
    }

    /// A panic's place names the same file: the check inside the library's
    /// function carries `<std>/src/Console.mr`, the project's its own.
    #[test]
    fn a_panic_in_the_library_names_the_library_file() {
        let target = Target::builtin("x86_64-linux").unwrap();
        let bytes = object_of_clashing_files(&target, CHECKED_SETTINGS);
        // The occurrences of the project's path, `src/Console.mr`, that are
        // not the tail of the library's `<std>/src/Console.mr`, which holds
        // it as a substring, and those that are.
        let (own, std_prefixed) = {
            let (path, prefix) = (&b"src/Console.mr"[..], &b"<std>/"[..]);
            let mut counts = (0, 0);
            for at in 0..bytes.len().saturating_sub(path.len() - 1) {
                if &bytes[at..at + path.len()] != path {
                    continue;
                }
                if bytes[..at].ends_with(prefix) {
                    counts.1 += 1;
                } else {
                    counts.0 += 1;
                }
            }
            counts
        };
        assert_eq!((own, std_prefixed), (1, 1), "own, prefixed");
    }

    #[test]
    fn an_object_has_no_debug_section_unless_the_profile_asks_for_line_tables() {
        for name in TARGETS {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of(TEXT, &target, CHECKED_SETTINGS);
            let file = object::File::parse(&*bytes).unwrap();
            assert_eq!(debug_sections(&file), Vec::<String>::new(), "{name}");
            let bytes = object_of(TEXT, &target, WITH_LINES);
            let file = object::File::parse(&*bytes).unwrap();
            for wanted in [".debug_info", ".debug_abbrev", ".debug_line"] {
                assert!(section(&file, wanted).is_some(), "{name}: no {wanted}");
            }
        }
    }

    /// The rows of each sequence of the object's line table, as
    /// `(offset in the function, file, line, column)`, and the names of the
    /// subprograms of its compile unit, with the compile unit's own
    /// attributes as `(name, value)`.
    #[derive(Debug)]
    struct Dwarf {
        /// Each subprogram's name and the path of the file it is declared in.
        declared: Vec<(String, String)>,
        version: u16,
        unit: Vec<(String, String)>,
        subprograms: Vec<String>,
        sequences: Vec<Vec<(u64, String, u64, u64)>>,
    }

    /// The column of a row, 0 for the left edge: a row at column 0 is
    /// reported, not skipped.
    fn column_of(kind: gimli::ColumnType) -> u64 {
        match kind {
            Column(column) => column.get(),
            gimli::ColumnType::LeftEdge => 0,
        }
    }

    #[test]
    fn a_row_at_the_left_edge_is_column_0() {
        assert_eq!(column_of(gimli::ColumnType::LeftEdge), 0);
        let one = std::num::NonZeroU64::new(1).unwrap();
        assert_eq!(column_of(Column(one)), 1);
    }

    type Reader<'a> = EndianSlice<'a, LittleEndian>;

    /// The path of `file` in the line program of `unit`, in the comp dir
    /// `.`: the folder is left out of it.
    fn path_in<'a>(
        dwarf: &gimli::Dwarf<Reader<'a>>,
        unit: &gimli::Unit<Reader<'a>>,
        header: &gimli::LineProgramHeader<Reader<'a>>,
        file: &gimli::FileEntry<Reader<'a>>,
    ) -> String {
        let text = |value| {
            let text = dwarf.attr_string(unit, value);
            text.map(|string| string.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let directory = file.directory(header).map(text).unwrap_or_default();
        let joined = format!("{directory}/{}", text(file.path_name()));
        joined
            .strip_prefix("./")
            .map_or_else(|| joined.clone(), str::to_owned)
    }

    fn read(file: &object::File<'_>) -> Dwarf {
        let load = |id: gimli::SectionId| -> Result<std::borrow::Cow<'_, [u8]>, ()> {
            Ok(section(file, id.name())
                .and_then(|section| section.uncompressed_data().ok())
                .unwrap_or_default())
        };
        let owned = gimli::DwarfSections::load(load).unwrap();
        let dwarf = owned.borrow(|data| EndianSlice::new(data, LittleEndian));
        let mut headers = dwarf.units();
        let header = headers.next().unwrap().expect("a compile unit");
        assert!(headers.next().unwrap().is_none(), "one compile unit");
        let unit = dwarf.unit(header).unwrap();
        let mut found = Dwarf {
            declared: Vec::new(),
            version: header.version(),
            unit: Vec::new(),
            subprograms: Vec::new(),
            sequences: Vec::new(),
        };
        let text = |value: gimli::AttributeValue<_>| {
            dwarf
                .attr_string(&unit, value)
                .map(|string| string.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        // Each subprogram's `DW_AT_low_pc` as the unlinked object holds it,
        // with no relocation applied: the line sequence of the same function
        // starts at that field, so a row's offset is measured from it.
        let mut low_pcs: Vec<u64> = Vec::new();
        let mut declared: Vec<(String, u64)> = Vec::new();
        let mut entries = unit.entries();
        while let Some(entry) = entries.next_dfs().unwrap() {
            if entry.tag() == constants::DW_TAG_compile_unit {
                for attribute in entry.attrs() {
                    let name = attribute.name().to_string();
                    found.unit.push((name, text(attribute.value())));
                }
            } else if entry.tag() == constants::DW_TAG_subprogram {
                let name = entry.attr_value(constants::DW_AT_name).unwrap();
                found.subprograms.push(text(name));
                let low_pc = entry.attr_value(constants::DW_AT_low_pc);
                assert!(
                    matches!(low_pc, Some(AttributeValue::Addr(_))),
                    "{low_pc:?}"
                );
                let Some(AttributeValue::Addr(pc)) = low_pc else {
                    continue;
                };
                low_pcs.push(pc);
                let value = entry.attr_value(constants::DW_AT_decl_file);
                assert!(matches!(value, Some(FileIndex(_))), "{value:?}");
                let Some(FileIndex(n)) = value else { continue };
                declared.push((found.subprograms.last().cloned().unwrap(), n));
            }
        }
        let program = unit.line_program.clone().expect("a line program");
        for (name, index) in declared {
            let header = program.header();
            let file = header.file(index).expect("a declared file");
            found
                .declared
                .push((name, path_in(&dwarf, &unit, header, file)));
        }
        let mut rows = program.rows();
        let mut current: Vec<(u64, String, u64, u64)> = Vec::new();
        while let Some((header, row)) = rows.next_row().unwrap() {
            // The sequences come in the subprograms' order.
            let start = low_pcs[found.sequences.len()];
            if row.end_sequence() {
                found.sequences.push(std::mem::take(&mut current));
                continue;
            }
            let path = path_in(&dwarf, &unit, header, row.file(header).unwrap());
            let line = row.line().map_or(0, |line| line.get());
            current.push((row.address() - start, path, line, column_of(row.column())));
        }
        found
    }

    #[test]
    fn the_rows_map_each_function_to_its_declaration_and_a_statement_to_its_place() {
        let add = TEXT.find("a + b").unwrap() as u64 + 1;
        let second_line = TEXT.find('\n').unwrap() + 1;
        let column = |needle: &str| (TEXT.find(needle).unwrap() - second_line) as u64 + 1;
        let (brace, call) = (column("{"), column("F(1, 2)"));
        for name in TARGETS {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of(TEXT, &target, WITH_LINES);
            let file = object::File::parse(&*bytes).unwrap();
            let dwarf = read(&file);
            // The functions in definition order, `__mora_main` not among
            // them: it is not Mora source.
            assert_eq!(
                dwarf.subprograms,
                ["UsersApi.Main", "UsersApi.F(int,int)"],
                "{name}"
            );
            assert_eq!(dwarf.sequences.len(), 2, "{name}: {:?}", dwarf.sequences);
            let (main, f) = (&dwarf.sequences[0], &dwarf.sequences[1]);
            // A function starts where its body does.
            for (rows, declaration, statement) in
                [(f, (1, add), (1, add)), (main, (2, brace), (2, call))]
            {
                let places: Vec<(u64, u64)> = rows.iter().map(|row| (row.2, row.3)).collect();
                // The first row is at the function's own start, on its line.
                // Cranelift gives the prologue the place of the first
                // instruction, so the column may be the first statement's.
                assert_eq!(
                    (rows[0].0, places[0].0),
                    (0, declaration.0),
                    "{name}: {rows:?}"
                );
                assert!(
                    places.contains(&statement),
                    "{name}: {places:?} lacks {statement:?}"
                );
                assert!(
                    rows.iter().all(|row| row.1 == "src/Program.mr"),
                    "{name}: {rows:?}"
                );
                assert!(
                    rows.windows(2).all(|pair| pair[0].0 < pair[1].0),
                    "{name}: {rows:?}"
                );
            }
        }
    }

    #[test]
    fn the_line_table_keeps_the_second_statement_of_a_function() {
        let text = "F(move a: int, move b: int): int => a + b;\n\
                    Main(): int {\n    let x = F(1, 2);\n    return F(x, 3);\n}\n";
        for name in TARGETS {
            let bytes = object_of(text, &Target::builtin(name).unwrap(), WITH_LINES);
            let file = object::File::parse(&*bytes).unwrap();
            let dwarf = read(&file);
            let main = dwarf
                .subprograms
                .iter()
                .position(|s| s == "UsersApi.Main")
                .unwrap();
            let rows = &dwarf.sequences[main];
            assert!(
                rows.iter()
                    .any(|(_, file, line, _)| file == "src/Program.mr" && *line == 4),
                "{name}: {rows:?}"
            );
        }
    }

    #[test]
    fn the_compile_unit_is_version_4_with_a_placeholder_folder_and_the_project_relative_name() {
        for name in TARGETS {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of(TEXT, &target, WITH_LINES);
            let file = object::File::parse(&*bytes).unwrap();
            let dwarf = read(&file);
            assert_eq!(dwarf.version, 4, "{name}");
            let attribute = |wanted: &str| {
                dwarf
                    .unit
                    .iter()
                    .find(|(name, _)| name == wanted)
                    .map(|(_, value)| value.as_str())
            };
            // ld64 writes a debug map only for a unit that has one: the same
            // constant on every machine, so no checkout path reaches the object.
            assert_eq!(
                attribute("DW_AT_comp_dir"),
                Some("."),
                "{name}: {:?}",
                dwarf.unit
            );
            assert_eq!(attribute("DW_AT_name"), Some("src/Program.mr"), "{name}");
            assert!(attribute("DW_AT_producer").is_some(), "{name}");
            assert!(attribute("DW_AT_stmt_list").is_some(), "{name}");
        }
    }

    /// The function symbols' offsets in the code section, which is where an
    /// unlinked object has them.
    fn function_offsets(file: &object::File<'_>) -> Vec<u64> {
        let mut offsets: Vec<u64> = file
            .symbols()
            .filter(|symbol| symbol.is_definition() && symbol.kind() == SymbolKind::Text)
            .map(|symbol| symbol.address())
            .collect();
        offsets.sort_unstable();
        offsets
    }

    #[test]
    fn every_address_in_the_dwarf_is_against_the_code_section_with_the_functions_offset() {
        // A reader of the unlinked object that applies no relocation (the
        // `backtrace` crate through `N_OSO`, `dsymutil`) must see each
        // function where it is: with a relocation against its symbol and a
        // zero addend, both functions began at 0 and the frame of one was
        // named after the other.
        for name in TARGETS {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of(TEXT, &target, WITH_LINES);
            let file = object::File::parse(&*bytes).unwrap();
            let offsets = function_offsets(&file);
            assert_eq!(offsets.len(), 3, "{name}: {offsets:?}");
            let mut found = std::collections::BTreeSet::new();
            for wanted in [".debug_info", ".debug_line"] {
                let section = section(&file, wanted).unwrap();
                let data = section.data().unwrap();
                for (at, relocation) in section.relocations() {
                    // ELF names a section by its symbol, Mach-O by its number.
                    let target = relocation.target();
                    let by_symbol = matches!(target, RelocationTarget::Symbol(index)
                        if file.symbol_by_index(index).unwrap().kind() == SymbolKind::Section);
                    let against_the_section =
                        by_symbol || matches!(target, RelocationTarget::Section(_));
                    assert!(against_the_section, "{name}: {wanted} at {at}");
                    // Mach-O keeps the addend in the field, as clang's
                    // object does; ELF has it in the relocation.
                    let value = if file.format() == object::BinaryFormat::MachO {
                        let at = usize::try_from(at).unwrap();
                        u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
                    } else {
                        u64::try_from(relocation.addend()).unwrap()
                    };
                    found.insert(value);
                }
            }
            // The two functions of the program, in the order they were
            // defined, are what the DWARF names.
            let wanted: std::collections::BTreeSet<u64> = offsets[..2].iter().copied().collect();
            assert!(
                wanted.is_subset(&found),
                "{name}: {found:?} lacks {wanted:?}"
            );
            assert!(
                found.len() >= 2 && found.iter().all(|value| *value < 0x1000),
                "{name}: {found:?}"
            );
        }
    }

    /// An ELF linker puts the DWARF sections of every object one after the
    /// other, so each offset into another section needs a relocation against
    /// that section, whose addend is the offset the field holds.
    #[test]
    fn an_elf_objects_offsets_into_other_dwarf_sections_are_relocations() {
        let target = Target::builtin("x86_64-linux").unwrap();
        let bytes = object_of(TEXT, &target, WITH_LINES);
        let file = object::File::parse(&*bytes).unwrap();
        // The names of the sections the section symbols stand for.
        let named: Vec<(RelocationTarget, String)> = file
            .symbols()
            .filter(|symbol| symbol.kind() == SymbolKind::Section)
            .map(|symbol| {
                let index = symbol.section_index().unwrap();
                let name = file.section_by_index(index).unwrap().name().unwrap();
                (RelocationTarget::Symbol(symbol.index()), name.to_owned())
            })
            .collect();
        // In a DWARF32 version 4 unit the abbreviation offset follows the
        // four-byte length and two-byte version.
        let info = section(&file, ".debug_info").unwrap();
        let abbrev = info
            .relocations()
            .find(|(at, _)| *at == 6)
            .unwrap()
            .1
            .target();
        assert!(named.contains(&(abbrev, ".debug_abbrev".to_owned())));
        let mut targets = std::collections::BTreeSet::new();
        for wanted in [".debug_info", ".debug_line"] {
            let section = section(&file, wanted).unwrap();
            let data = section.data().unwrap();
            // The addresses against the code section are the other test's:
            // only a DWARF section is the target here.
            let into_dwarf = section.relocations().filter_map(|(at, relocation)| {
                let (_, name) = named.iter().find(|(t, _)| *t == relocation.target())?;
                let at = usize::try_from(at).unwrap();
                Some((at, relocation.addend(), name.clone()))
            });
            for (at, addend, name) in into_dwarf.filter(|found| found.2.starts_with(".debug_")) {
                let field = u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
                assert_eq!(addend, i64::from(field), "{wanted} at {at} into {name}");
                targets.insert((wanted, name));
            }
        }
        // The compile unit names its abbreviations and its line program; the
        // strings are inline in version 4.
        for expected in [
            (".debug_info", ".debug_abbrev"),
            (".debug_info", ".debug_line"),
        ] {
            assert!(
                targets.contains(&(expected.0, expected.1.to_owned())),
                "{expected:?} not in {targets:?}"
            );
        }
    }
}
