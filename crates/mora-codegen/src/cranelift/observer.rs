//! The hook through which code generation tells an interested party about
//! each function it compiles (§14.13): once before Cranelift compiles it,
//! with its IR, and once after, with the compiled code, while the compiler's
//! context still holds it. The JIT ignores both; an object keeps what its
//! unwind tables and, on request, its line tables and its Cranelift IR text
//! need.

use std::fmt::Write as _;

use cranelift_codegen::CompiledCode;
use cranelift_codegen::ir;
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::isa::unwind::UnwindInfo;
use cranelift_module::FuncId;
use mora_span::SourceFile;

use super::cranelift_error;
use crate::error::CodegenError;

/// A place in a source file: the line and the column, counting from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Location {
    pub(super) file: SourceFile,
    pub(super) line: u32,
    pub(super) column: u32,
}

/// Where the code of a function comes from in the source.
pub(super) struct Lines<'a> {
    /// Where the function is declared, where its first instruction is.
    pub(super) own: Option<Location>,
    /// The place of each source location the lowering gave an instruction
    /// (the number it set is the position here), `None` for one outside its
    /// file.
    pub(super) spans: &'a [Option<Location>],
}

/// What [`define_program`](super::define_program) tells about each function
/// it compiles: every function of the program, in definition order, and then
/// `__mora_main`.
pub(super) trait Observer {
    /// Whether [`Observer::after_compile`] reads the places of the code, so
    /// that the code generator looks them up.
    fn wants_lines(&self) -> bool {
        false
    }

    /// The function with the symbol `symbol`, lowered and about to be
    /// compiled; `function` is its IR as the code generator built it, before
    /// Cranelift optimizes it.
    fn before_compile(&mut self, symbol: &str, function: &ir::Function);

    /// The function `id`, compiled: `code` holds its machine code and what
    /// its unwind information for `isa` is made from, and `lines` says where
    /// in the source its code comes from (empty unless
    /// [`Observer::wants_lines`]).
    ///
    /// # Errors
    ///
    /// [`CodegenError::Cranelift`] when Cranelift cannot give the unwind
    /// information the observer asks for.
    fn after_compile(
        &mut self,
        id: FuncId,
        symbol: &str,
        code: &CompiledCode,
        isa: &dyn TargetIsa,
        lines: &Lines<'_>,
    ) -> Result<(), CodegenError>;
}

/// The observer of the JIT, which wants nothing.
pub(super) struct NoObserver;

impl Observer for NoObserver {
    fn before_compile(&mut self, _symbol: &str, _function: &ir::Function) {}

    fn after_compile(
        &mut self,
        _id: FuncId,
        _symbol: &str,
        _code: &CompiledCode,
        _isa: &dyn TargetIsa,
        _lines: &Lines<'_>,
    ) -> Result<(), CodegenError> {
        Ok(())
    }
}

/// A row of a function's line table: from `offset` bytes into the function's
/// code, the code comes from `location`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Row {
    pub(super) offset: u32,
    pub(super) location: Location,
}

/// What the observer of an object keeps of one function.
pub(super) struct Compiled {
    /// The function's id in the module, which names its symbol in the object.
    pub(super) id: FuncId,
    /// Its symbol, as the code generator wrote it.
    pub(super) symbol: String,
    /// The size of its code in bytes.
    pub(super) size: u32,
    /// Its System V unwind information, when the object has unwind tables.
    pub(super) unwind: Option<UnwindInfo>,
    /// Where it is declared, when the object has line tables.
    pub(super) own: Option<Location>,
    /// Its line table: rows in increasing order of offset, the first at 0.
    pub(super) rows: Vec<Row>,
}

/// The observer of an object: it keeps, for each function in the order it was
/// compiled, what the object's unwind tables and line tables need, and
/// optionally the text of the Cranelift IR each function was compiled from.
pub(super) struct ObjectObserver {
    /// Whether it keeps each function's unwind information.
    unwind: bool,
    /// Whether it keeps the places of each function's code.
    lines: bool,
    /// The text of the IR so far, when it keeps it.
    clif: Option<String>,
    /// The functions compiled so far, in order.
    functions: Vec<Compiled>,
}

/// What an [`ObjectObserver`] keeps.
#[derive(Clone, Copy)]
pub(super) struct Keeps {
    /// The unwind information of each function.
    pub(super) unwind: bool,
    /// The places of each function's code.
    pub(super) lines: bool,
    /// The text of the IR of each function.
    pub(super) clif: bool,
}

impl ObjectObserver {
    /// An observer that keeps what `keeps` names.
    pub(super) fn new(keeps: Keeps) -> Self {
        Self {
            unwind: keeps.unwind,
            lines: keeps.lines,
            clif: keeps.clif.then(String::new),
            functions: Vec::new(),
        }
    }

    /// What it kept: each function, and the text of the IR of all of them,
    /// one function after the other, when it was asked to keep it.
    pub(super) fn finish(self) -> (Vec<Compiled>, Option<String>) {
        (self.functions, self.clif)
    }
}

impl Observer for ObjectObserver {
    fn wants_lines(&self) -> bool {
        self.lines
    }

    fn before_compile(&mut self, symbol: &str, function: &ir::Function) {
        if let Some(text) = &mut self.clif {
            if !text.is_empty() {
                text.push('\n');
            }
            // A comment names the symbol, which the function's own name
            // (`u0:3`) does not.
            // Writing to a `String` cannot fail.
            let _ = write!(text, "; {symbol}\n{}", function.display());
        }
    }

    fn after_compile(
        &mut self,
        id: FuncId,
        symbol: &str,
        code: &CompiledCode,
        isa: &dyn TargetIsa,
        lines: &Lines<'_>,
    ) -> Result<(), CodegenError> {
        let unwind = if self.unwind {
            code.create_unwind_info(isa).map_err(cranelift_error)?
        } else {
            None
        };
        self.functions.push(Compiled {
            id,
            symbol: symbol.to_owned(),
            size: code.code_info().total_size,
            unwind,
            own: lines.own,
            rows: rows(code, lines),
        });
        Ok(())
    }
}

/// The line table of a function: a row at each change of place in its code.
/// Cranelift gives each prologue no place, so the places it reports start
/// after it: the function's own place, where it is declared, covers the
/// code before the first of them, as a row at offset 0 when there is none
/// there. Two places at one offset leave the later one, and a place the row
/// before already has is not repeated.
fn rows(code: &CompiledCode, lines: &Lines<'_>) -> Vec<Row> {
    let places = code
        .buffer
        .get_srclocs_sorted()
        .iter()
        .filter_map(|srcloc| {
            let index = span_index(srcloc.loc)?;
            Some((srcloc.start, lines.spans.get(index).copied().flatten()))
        });
    rows_from_places(places, lines.own)
}

fn span_index(loc: ir::MaybeRelSourceLoc) -> Option<usize> {
    (loc.is_abs() && !loc.as_abs().is_default()).then(|| loc.as_abs().bits() as usize)
}

fn rows_from_places(
    places: impl IntoIterator<Item = (u32, Option<Location>)>,
    own: Option<Location>,
) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for (offset, location) in places {
        let Some(location) = location else { continue };
        let row = Row { offset, location };
        match rows.last_mut() {
            Some(last) if last.offset == row.offset => *last = row,
            Some(last) if last.location == row.location => {}
            _ => rows.push(row),
        }
    }
    let covered = rows.first().is_some_and(|first| first.offset == 0);
    let own = own.filter(|_| !covered).map(|location| Row {
        offset: 0,
        location,
    });
    own.into_iter().chain(rows).collect()
}

#[cfg(test)]
mod tests {
    use cranelift_codegen::CompiledCode;
    use cranelift_codegen::ir;
    use cranelift_codegen::isa::TargetIsa;
    use cranelift_module::FuncId;
    use cranelift_object::{ObjectBuilder, ObjectModule};
    use mora_hir::test_support::TestDb;

    use super::*;
    use crate::Settings;
    use crate::cranelift::{MAIN, cranelift_error, define_program, isa};
    use crate::error::CodegenError;
    use crate::layout::Layouts;
    use crate::program::Program;
    use crate::test_util::{CHECKED_SETTINGS, app_of, x86_64};

    fn declaration(db: &TestDb) -> Location {
        Location {
            file: db.file("main.mr", "Main(): int {\n    return 3;\n}"),
            line: 1,
            column: 1,
        }
    }

    #[test]
    fn rows_cover_the_prologue_before_the_first_kept_place() {
        let db = TestDb::default();
        let own = declaration(&db);
        let body = Location { line: 2, ..own };
        let places = [(0, None), (4, Some(body)), (8, Some(body))];
        assert_eq!(
            rows_from_places(places, Some(own)),
            [
                Row {
                    offset: 0,
                    location: own
                },
                Row {
                    offset: 4,
                    location: body
                },
            ]
        );
    }

    #[test]
    fn rows_keep_different_places_at_different_offsets() {
        let db = TestDb::default();
        let own = declaration(&db);
        let first = Location { line: 2, ..own };
        let second = Location { line: 3, ..own };
        let places = [(0, None), (4, Some(first)), (8, Some(second))];
        assert_eq!(
            rows_from_places(places, Some(own)),
            [
                Row {
                    offset: 0,
                    location: own
                },
                Row {
                    offset: 4,
                    location: first
                },
                Row {
                    offset: 8,
                    location: second
                },
            ]
        );
    }

    #[test]
    fn rows_keep_the_last_place_at_zero_without_a_declaration_row() {
        let db = TestDb::default();
        let own = declaration(&db);
        let first = Location { line: 2, ..own };
        let later = Location { column: 5, ..first };
        let places = [(0, Some(first)), (0, Some(later))];
        assert_eq!(
            rows_from_places(places, Some(own)),
            [Row {
                offset: 0,
                location: later
            }]
        );
    }

    #[test]
    fn rows_keep_only_the_declaration_when_no_place_is_known() {
        let db = TestDb::default();
        let own = declaration(&db);
        assert_eq!(
            rows_from_places([(3, None)], Some(own)),
            [Row {
                offset: 0,
                location: own
            }]
        );
    }

    /// A function's symbol, its own place and its statements', as (line, column).
    type Place = (String, Option<(u32, u32)>, Vec<(u32, u32)>);

    /// What an observer was told, in order, and where each function and its
    /// statements are, by symbol.
    #[derive(Default)]
    struct Recording {
        calls: Vec<String>,
        places: Vec<Place>,
    }

    impl Observer for Recording {
        fn wants_lines(&self) -> bool {
            true
        }

        fn before_compile(&mut self, symbol: &str, function: &ir::Function) {
            self.calls
                .push(format!("before {symbol}: {}", function.dfg.num_insts() > 0));
        }

        fn after_compile(
            &mut self,
            _id: FuncId,
            symbol: &str,
            code: &CompiledCode,
            _isa: &dyn TargetIsa,
            lines: &Lines<'_>,
        ) -> Result<(), CodegenError> {
            let place = |location: &Location| (location.line, location.column);
            self.places.push((
                symbol.to_owned(),
                lines.own.as_ref().map(place),
                lines.spans.iter().flatten().map(place).collect(),
            ));
            self.calls.push(format!(
                "after {symbol}: {}",
                !code.buffer.data().is_empty()
            ));
            Ok(())
        }
    }

    /// Defines the program of `text` in an object module for x86_64 with
    /// `observer`.
    fn define(text: &str, observer: &mut dyn Observer) -> Vec<String> {
        let db = TestDb::default();
        let project = app_of(&db, text);
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let target = x86_64();
        let isa = isa(&target, CHECKED_SETTINGS, true).unwrap();
        let builder = ObjectBuilder::new(isa, "mora", cranelift_module::default_libcall_names())
            .map_err(cranelift_error)
            .unwrap();
        let mut module = ObjectModule::new(builder);
        let layouts = Layouts::new(program.db(), &target);
        let settings = Settings {
            line_tables: true,
            ..CHECKED_SETTINGS
        };
        let files = crate::cranelift::runtime::Files::for_program(&program);
        define_program(&mut module, &program, &files, &layouts, settings, observer).unwrap();
        program
            .functions()
            .iter()
            .map(|f| f.symbol.clone())
            .collect()
    }

    #[test]
    fn an_observer_sees_each_function_and_then_the_entry_once_in_definition_order() {
        let mut recording = Recording::default();
        let symbols = define(
            "G(): int => 2;\nMain(): int { return G(); }\n",
            &mut recording,
        );
        let mut expected = Vec::new();
        for symbol in symbols.iter().chain([&MAIN.to_owned()]) {
            expected.push(format!("before {symbol}: true"));
            // The compiled code is there when the observer is told.
            expected.push(format!("after {symbol}: true"));
        }
        assert_eq!(recording.calls, expected);
        assert_eq!(symbols.len(), 2);
    }

    #[test]
    fn an_observer_is_told_where_a_function_and_its_statements_are() {
        let mut recording = Recording::default();
        let symbols = define("Main(): int {\n    return 3;\n}\n", &mut recording);
        let find = |symbol: &str| {
            recording
                .places
                .iter()
                .find(|place| place.0 == symbol)
                .unwrap()
        };
        // The function starts where its body does, and a statement is on the
        // line it is written on.
        let main = find(&symbols[0]);
        assert_eq!(main.1, Some((1, 13)));
        assert!(main.2.iter().any(|(line, _)| *line == 2), "{:?}", main.2);
        // `__mora_main` is not Mora source.
        let entry = find(MAIN);
        assert_eq!((entry.1, entry.2.len()), (None, 0));
    }

    #[test]
    fn only_an_absolute_nondefault_location_indexes_the_spans() {
        let absolute = |bits| ir::MaybeRelSourceLoc::abs(ir::SourceLoc::new(bits));
        let relative = ir::MaybeRelSourceLoc::rel(ir::RelSourceLoc::new(7));
        assert_eq!(span_index(absolute(7)), Some(7));
        assert_eq!(
            span_index(ir::MaybeRelSourceLoc::abs(ir::SourceLoc::default())),
            None
        );
        assert_eq!(span_index(relative), None);
    }

    #[test]
    fn clif_separates_its_function_comments_with_one_blank_line() {
        let mut observer = ObjectObserver::new(Keeps {
            unwind: false,
            lines: false,
            clif: true,
        });
        let symbols = define("Main(): int { return 3; }\n", &mut observer);
        let (_, clif) = observer.finish();
        let clif = clif.unwrap();
        assert!(clif.starts_with(&format!("; {}\n", symbols[0])), "{clif}");
        assert!(clif.contains(&format!("}}\n\n; {MAIN}\n")), "{clif}");
    }

    #[test]
    fn the_jit_observer_does_nothing() {
        let mut none = NoObserver;
        assert!(!none.wants_lines());
        let symbols = define("Main(): int { return 3; }\n", &mut none);
        assert_eq!(symbols.len(), 1);
    }
}
