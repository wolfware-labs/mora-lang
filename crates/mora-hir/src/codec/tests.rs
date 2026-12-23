//! Bounds and rebinding of the standard library's wire identities.

use la_arena::RawIdx;
use mora_span::{FileId, Span, TextRange, TextSize};

use super::*;
use crate::test_support::TestDb;
use crate::{
    BodyOwner, Construct, ExtensionMemberId, ItemId, ItemIdx, ItemKind, TupleElem, Ty, Unsupported,
    item_tree,
};

fn size(value: u32) -> TextSize {
    TextSize::new(value)
}

#[test]
fn span_and_type_ids_rebind_to_a_shifted_database() {
    let first = TestDb::isolated();
    let second = TestDb::isolated();
    second.file("src/Foreign.mr", "");
    let source = "struct A { } /* é */";
    let first_project = first.std_project(&[("src/File.mr", source)]);
    let second_project = second.std_project(&[("src/File.mr", source)]);
    let file = first_project.files(&first)[0];
    let other_file = second_project.files(&second)[0];
    let item = item_tree(&first, file).items().next().unwrap().0;
    let other_item = item_tree(&second, other_file).items().next().unwrap().0;
    let span = Span::new(FileId::new(0), TextRange::new(size(0), size(6)));
    let ty = Ty::Tuple(vec![TupleElem {
        name: Some("value".into()),
        ty: Ty::Struct(ItemId {
            project: first_project,
            file,
            item,
        }),
    }]);

    let first_ids = StdIds::new(&first, first_project).unwrap();
    let second_ids = StdIds::new(&second, second_project).unwrap();
    let mut writer = Encoder::new(1024);
    first_ids.write_span(&mut writer, span).unwrap();
    first_ids.write_type(&mut writer, &ty).unwrap();

    let payload = writer.finish();
    let mut reader = Decoder::new(&payload, 1024).unwrap();
    assert_eq!(
        second_ids.read_span(&mut reader).unwrap(),
        Span::new(FileId::new(1), span.range)
    );
    let expected = Ty::Tuple(vec![TupleElem {
        name: Some("value".into()),
        ty: Ty::Struct(ItemId {
            project: second_project,
            file: other_file,
            item: other_item,
        }),
    }]);
    assert_eq!(second_ids.read_type(&mut reader).unwrap(), expected);
    assert!(reader.finish().is_ok());
}

#[test]
fn spans_reject_offsets_inside_a_character_and_reversed_ranges() {
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/File.mr", "/* é */")]);
    let ids = StdIds::new(&db, project).unwrap();
    for (start, end) in [(4_u32, 5_u32), (5, 3), (0, 9)] {
        let mut bytes = Vec::new();
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(start.to_le_bytes());
        bytes.extend(end.to_le_bytes());
        let mut reader = Decoder::new(&bytes, 1024).unwrap();
        assert!(ids.read_span(&mut reader).is_err(), "{start}..{end}");
    }
}

#[test]
fn count_and_text_checks_stop_before_reservation() {
    let read = |bytes: &[u8]| {
        let mut reader = Decoder::new(bytes, 1024).unwrap();
        reader.sequence(1, |reader| reader.byte())
    };
    assert_eq!(read(&[2, 0, 0, 0, 1, 2]).unwrap(), [1, 2]);
    assert!(read(&[3, 0, 0, 0, 1, 2]).is_err());
    assert!(read(&[255, 255, 255, 255]).is_err());
    assert!(
        Decoder::new(&[1, 0, 0, 0, 255], 1024)
            .unwrap()
            .text()
            .is_err()
    );
    assert!(Decoder::new(&[2], 1024).unwrap().boolean().is_err());
    assert!(Decoder::new(&[0, 1], 1).is_err());
}

#[test]
fn type_nesting_is_bounded_for_readers_and_writers() {
    let db = TestDb::isolated();
    let ids = StdIds::new(&db, db.embedded_std()).unwrap();
    let wrap = |ty| Ty::Tuple(vec![TupleElem { name: None, ty }]);
    let with_depth = |depth| (1..depth).fold(Ty::String, |ty, _| wrap(ty));
    let mut writer = Encoder::new(1024);
    let at_limit = with_depth(32);
    ids.write_type(&mut writer, &at_limit).unwrap();
    let valid = writer.finish();
    let mut reader = Decoder::new(&valid, 1024).unwrap();
    assert_eq!(ids.read_type(&mut reader).unwrap(), at_limit);
    assert_eq!(
        ids.write_type(&mut Encoder::new(1024), &with_depth(33)),
        Err(CodecError::Limit)
    );
    let mut too_deep = vec![2, 1, 0, 0, 0, 0];
    too_deep.extend(valid);
    let mut reader = Decoder::new(&too_deep, 1024).unwrap();
    assert_eq!(ids.read_type(&mut reader), Err(CodecError::Limit));
}

#[test]
fn the_aggregate_budget_counts_even_zero_sized_items() {
    let total = 16_u32 * 1024 * 1024;
    let mut bytes = Vec::new();
    bytes.extend((total - 1).to_le_bytes());
    bytes.extend(1_u32.to_le_bytes());
    bytes.extend(1_u32.to_le_bytes());
    let mut reader = Decoder::new(&bytes, 1024).unwrap();
    assert_eq!(reader.count::<()>(0).unwrap(), (total - 1) as usize);
    assert_eq!(reader.count::<()>(0).unwrap(), 1);
    assert_eq!(reader.count::<()>(0), Err(CodecError::Limit));
    let mut writer = Encoder::new(1024);
    writer.count::<()>((total - 1) as usize).unwrap();
    writer.count::<()>(1).unwrap();
    assert_eq!(writer.count::<()>(1), Err(CodecError::Limit));
}

#[test]
fn types_keep_every_primitive_and_unsupported_construct() {
    use crate::test_support::library_row_id;
    use crate::{Construct, Primitive, Unsupported};

    let db = TestDb::isolated();
    let source = "struct S<T> {} class C {} union U {} enum E {} interface I {}";
    let project = db.std_project(&[("src/Items.mr", source)]);
    let ids = StdIds::new(&db, project).unwrap();
    let file = project.files(&db)[0];
    let items: Vec<_> = item_tree(&db, file)
        .items()
        .map(|(item, _)| ItemId {
            project,
            file,
            item,
        })
        .collect();
    let mut tys = vec![
        Ty::String,
        Ty::UNIT,
        Ty::Never,
        Ty::Error,
        Ty::Struct(items[0]),
    ];
    tys.extend(
        [
            Primitive::Bool,
            Primitive::Byte,
            Primitive::SByte,
            Primitive::Short,
            Primitive::UShort,
            Primitive::Int,
            Primitive::UInt,
            Primitive::Long,
            Primitive::ULong,
            Primitive::NInt,
            Primitive::NUInt,
            Primitive::Float,
            Primitive::Double,
            Primitive::Char,
        ]
        .map(Ty::Primitive),
    );
    tys.extend(
        [
            (Construct::Generic, Some(items[0])),
            (Construct::Class, Some(items[1])),
            (Construct::Union, Some(items[2])),
            (Construct::Enum, Some(items[3])),
            (Construct::Interface, Some(items[4])),
            (Construct::TypeParam, None),
            (Construct::Array, None),
            (Construct::Optional, None),
            (Construct::Function, None),
            (Construct::Weak, None),
            (Construct::Any, None),
            (Construct::Splice, None),
            (Construct::External(library_row_id("Std.Option")), None),
        ]
        .map(|(construct, item)| {
            Ty::Unsupported(Unsupported {
                construct,
                item,
                parts: vec![Ty::String],
            })
        }),
    );
    let mut writer = Encoder::new(4096);
    writer
        .sequence(&tys, |writer, ty| ids.write_type(writer, ty))
        .unwrap();
    let bytes = writer.finish();
    let mut reader = Decoder::new(&bytes, 4096).unwrap();
    assert_eq!(
        reader.sequence(1, |reader| ids.read_type(reader)).unwrap(),
        tys
    );
    reader.finish().unwrap();
    for limit in 0..bytes.len() {
        let mut writer = Encoder::new(limit);
        let written = writer.sequence(&tys, |writer, ty| ids.write_type(writer, ty));
        assert_eq!(written, Err(CodecError::Limit), "{limit}");
    }

    let foreign = db.std_project(&[("src/Items.mr", source)]);
    let foreign_file = foreign.files(&db)[0];
    let item = item_tree(&db, foreign_file).items().next().unwrap().0;
    let ty = Ty::Struct(ItemId {
        project: foreign,
        file: foreign_file,
        item,
    });
    assert_eq!(
        ids.write_type(&mut Encoder::new(4096), &ty),
        Err(CodecError::Invalid)
    );
}

fn assert_declaration_order(text: &str, expected: &[(&str, Option<usize>)]) {
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/Functions.mr", text)]);
    let file = project.files(&db)[0];
    let owner = crate::body_owners(&db, file)[0];
    let hir = crate::body(&db, file, owner);
    let declarations = local_declarations(hir);
    let captures = crate::local_functions(&db, project, file, owner);
    let declared = |id: crate::LocalId, parent| (hir.locals[id].name.as_str(), parent);
    let first: Vec<_> = declarations
        .iter()
        .map(|entry| declared(entry.function.local, entry.parent))
        .collect();
    let second: Vec<_> = captures
        .iter()
        .map(|entry| declared(entry.local, entry.outer))
        .collect();
    assert_eq!(first, second);
    assert_eq!(first, expected);
}

#[test]
fn declaration_walk_matches_capture_order_and_nesting() {
    assert_declaration_order(
        r#"
        public F(value: int): int {
            if (value > 0) {
                Pick(n: int): int {
                    Inner(x: int): int => n + x;
                    return Inner(value);
                }
                return Pick(1);
            }
            {
                Pick(n: int): int => n + value;
                return Pick(2);
            }
        }
    "#,
        &[("Pick", None), ("Inner", Some(0)), ("Pick", None)],
    );
}

#[test]
fn declaration_walk_skips_functions_in_local_function_defaults() {
    assert_declaration_order(
        "F() { G(x: int = () => { let w = 1; H(): int => w; }) {} }",
        &[("G", None)],
    );
}

#[test]
fn declaration_walk_reaches_every_statement_and_pattern_form() {
    let db = TestDb::isolated();
    let project = db.std_project(&[(
        "src/Walk.mr",
        r#"
        public F(value: int, items: List<int>): int {
            let (first, second) = Pair();
            Seed(n: int = 1): int => n;
            if (value > 0) { A(): int => 1; } else { B(): int => 2; }
            while (value > 0) { C(): int => 3; value--; }
            do { D(): int => 4; } while (value > 0);
            for (var i = 0; i < 3; i++) { E(): int => 5; }
            for (i = 0, j = 1; ; i++, j--) break;
            foreach (let (key, other) in items) { G(): int => 7; }
            unsafe { H(): int => 8; }
            match (value) {
                0 or 1 when value > 0 => { I(): int => 9; },
                > 100 and < 200 => 1,
                not none => 1,
                Circle(let r) => 1,
                Shape.Rect(_, > 0) => 1,
                (0, let y) => 1,
                (X: 0, Y: _) => 1,
                { Name: "Ada", Age: > 18 } => 1,
                User { Name: "Ada" } v => 1,
                [1, .. let rest] => 1,
                [_, .., 0] => 1,
                User u => 1,
                _ => 0,
            }
            let ok = value is Circle c && value is [_, 0];
            let made = match (value) { _ => { J(): int => 0; 1 } };
            return 0;
        }
    "#,
    )]);
    let file = project.files(&db)[0];
    let owner = crate::body_owners(&db, file)[0];
    let hir = crate::body(&db, file, owner);
    let names: Vec<_> = local_declarations(hir)
        .iter()
        .map(|entry| hir.locals[entry.function.local].name.as_str())
        .collect();
    assert_eq!(names, ["Seed", "A", "B", "C", "D", "E", "G", "H", "I", "J"]);
}

#[test]
fn item_indices_are_checked_against_the_arena_length() {
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/File.mr", "struct A { } struct B { }")]);
    let file = project.files(&db)[0];
    let ids = StdIds::new(&db, project).unwrap();
    let tree = item_tree(&db, file);
    let count = u32::try_from(tree.item_count()).unwrap();
    assert_eq!(count, 2);
    let at = |index: u32| {
        ids.item_kind(ItemId {
            project,
            file,
            item: ItemIdx::from_raw(RawIdx::from_u32(index)),
        })
    };
    assert_eq!(at(0).unwrap(), ItemKind::Struct);
    assert_eq!(at(count - 1).unwrap(), ItemKind::Struct);
    for index in [count, count + 1, u32::MAX] {
        assert_eq!(at(index), Err(CodecError::Invalid), "{index}");
    }
}

#[test]
fn ids_need_a_standard_library_of_distinct_files() {
    let db = TestDb::isolated();
    let app = db.project(
        "app",
        mora_span::ProjectKind::Lib,
        &[("src/File.mr", "")],
        Vec::new(),
    );
    assert!(matches!(StdIds::new(&db, app), Err(CodecError::Invalid)));
    let file = db.file("src/File.mr", "");
    let twice = mora_span::Project::new(
        &db,
        "std".into(),
        vec![file, file],
        "Std".into(),
        mora_span::ProjectKind::Lib,
        "src/Program.mr".into(),
        Vec::new(),
        true,
    );
    assert!(matches!(StdIds::new(&db, twice), Err(CodecError::Invalid)));
}

#[test]
fn errors_name_what_went_wrong_and_writers_refuse_past_their_limit() {
    assert_eq!(
        CodecError::Invalid.to_string(),
        "invalid standard library payload"
    );
    assert_eq!(
        CodecError::Limit.to_string(),
        "standard library payload exceeds a codec limit"
    );
    assert_eq!(Encoder::new(3).u32(1), Err(CodecError::Limit));
    assert_eq!(Encoder::new(4).u32(1), Ok(()));
}

#[test]
fn type_tags_and_library_rows_outside_the_wire_format_are_rejected() {
    let db = TestDb::isolated();
    let ids = StdIds::new(&db, db.embedded_std()).unwrap();
    let mut unknown_construct = vec![4, 13];
    unknown_construct.extend([0, 0, 0, 0, 0]);
    let mut unknown_row = vec![4, 12, 4, 0, 0, 0];
    unknown_row.extend(b"Nope");
    unknown_row.extend([0, 0, 0, 0, 0]);
    for bytes in [unknown_construct, unknown_row, vec![7]] {
        let mut reader = Decoder::new(&bytes, 1024).unwrap();
        assert_eq!(ids.read_type(&mut reader), Err(CodecError::Invalid));
    }
}

#[test]
fn extension_members_and_locals_are_checked_against_their_arenas() {
    let db = TestDb::isolated();
    let source =
        "public struct P { public X: int; } public extension (p: P) { public Both: int => p.X; }";
    let project = db.std_project(&[("src/File.mr", source)]);
    let other = db.std_project(&[("src/File.mr", source)]);
    let file = project.files(&db)[0];
    let ids = StdIds::new(&db, project).unwrap();
    let member = |project, member| ExtensionMemberId {
        project,
        file,
        block: 0,
        member,
    };
    let mut writer = Encoder::new(1024);
    ids.write_extension(&mut writer, member(project, 1))
        .unwrap();
    assert_eq!(
        ids.write_extension(&mut Encoder::new(1024), member(other, 1)),
        Err(CodecError::Invalid)
    );
    for bad in [0_u32, 2] {
        let mut bytes = Vec::new();
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(bad.to_le_bytes());
        let mut reader = Decoder::new(&bytes, 1024).unwrap();
        assert_eq!(ids.read_extension(&mut reader), Err(CodecError::Invalid));
    }

    let owner = crate::body_owners(&db, file)
        .into_iter()
        .find(|&owner| crate::body(&db, file, owner).root.is_some())
        .unwrap();
    let hir = crate::body(&db, file, owner);
    let beyond = crate::LocalId::from_raw(RawIdx::from_u32(u32::MAX));
    assert_eq!(
        StdIds::write_local(&mut Encoder::new(1024), hir, beyond),
        Err(CodecError::Invalid)
    );
    let bytes = u32::MAX.to_le_bytes();
    let mut reader = Decoder::new(&bytes, 1024).unwrap();
    assert_eq!(
        StdIds::read_local(&mut reader, hir),
        Err(CodecError::Invalid)
    );
}

#[test]
fn cached_expressions_must_belong_to_their_body() {
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/File.mr", "public F(x: int = 1): int => x;")]);
    let file = project.files(&db)[0];
    let owner = crate::body_owners(&db, file)[0];
    let hir = crate::body(&db, file, owner);
    let end = u32::try_from(hir.exprs.len()).unwrap();
    let id = |n| crate::ExprId::from_raw(RawIdx::from_u32(n));
    for n in [end - 1, end, u32::MAX] {
        let mut out = Encoder::new(64);
        let bytes = n.to_le_bytes();
        let mut input = Decoder::new(&bytes, 64).unwrap();
        let expected = (n < end).then_some(id(n)).ok_or(CodecError::Invalid);
        assert_eq!(
            StdIds::write_expr(&mut out, hir, id(n)),
            expected.map(|_| ())
        );
        assert_eq!(StdIds::read_expr(&mut input, hir), expected);
    }
}

#[test]
fn wide_numbers_survive_a_round_trip_and_trailing_bytes_are_refused() {
    let unsigned = [2_u64, 0x0123_4567_89AB_CDEF, u64::MAX];
    let signed = [2_i128, -2, i128::MIN + 7, i128::MAX - 7, 1 << 100];
    let mut writer = Encoder::new(1024);
    for value in unsigned {
        writer.u64(value).unwrap();
    }
    for value in signed {
        writer.i128(value).unwrap();
    }
    let bytes = writer.finish();
    assert_eq!(bytes.len(), unsigned.len() * 8 + signed.len() * 16);
    let mut reader = Decoder::new(&bytes, 1024).unwrap();
    for value in unsigned {
        assert_eq!(reader.u64().unwrap(), value);
    }
    for value in signed {
        assert_eq!(reader.i128().unwrap(), value);
    }
    assert_eq!(reader.finish(), Ok(()));
    assert_eq!(Encoder::new(7).u64(2), Err(CodecError::Limit));
    assert_eq!(Encoder::new(15).i128(2), Err(CodecError::Limit));

    let mut reader = Decoder::new(&[0, 0], 1024).unwrap();
    reader.byte().unwrap();
    assert_eq!(reader.finish(), Err(CodecError::Invalid));
}

fn owners() -> [BodyOwner; 5] {
    let item = |index| ItemIdx::from_raw(RawIdx::from_u32(index));
    [
        BodyOwner::TopLevel,
        BodyOwner::Item(item(3)),
        BodyOwner::Value(item(4), 5),
        BodyOwner::Member(item(6), 7),
        BodyOwner::Extension(8, 9),
    ]
}

#[test]
fn every_kind_of_body_owner_round_trips_and_only_its_own_value_is_accepted() {
    let all = owners();
    for owner in all {
        let mut writer = Encoder::new(1024);
        StdIds::write_owner(&mut writer, owner).unwrap();
        let bytes = writer.finish();
        assert!(!bytes.is_empty(), "{owner:?}");
        for expected in all {
            let mut reader = Decoder::new(&bytes, 1024).unwrap();
            let read = StdIds::read_owner(&mut reader, expected);
            if owner == expected {
                assert_eq!(read, Ok(()), "{owner:?}");
                assert_eq!(reader.finish(), Ok(()), "{owner:?}");
            } else {
                assert_eq!(read, Err(CodecError::Invalid), "{owner:?} as {expected:?}");
            }
        }
    }
    let bumped = |owner| match owner {
        BodyOwner::Item(_) => BodyOwner::Item(ItemIdx::from_raw(RawIdx::from_u32(4))),
        BodyOwner::Value(item, _) => BodyOwner::Value(item, 6),
        BodyOwner::Member(item, _) => BodyOwner::Member(item, 8),
        BodyOwner::Extension(block, _) => BodyOwner::Extension(block, 10),
        BodyOwner::TopLevel => BodyOwner::TopLevel,
    };
    for owner in all.into_iter().skip(1) {
        let mut writer = Encoder::new(1024);
        StdIds::write_owner(&mut writer, owner).unwrap();
        let bytes = writer.finish();
        let mut reader = Decoder::new(&bytes, 1024).unwrap();
        assert_eq!(
            StdIds::read_owner(&mut reader, bumped(owner)),
            Err(CodecError::Invalid),
            "{owner:?}"
        );
    }
    assert_eq!(
        StdIds::write_owner(&mut Encoder::new(0), BodyOwner::TopLevel),
        Err(CodecError::Limit)
    );
    let mut reader = Decoder::new(&[5], 1024).unwrap();
    assert_eq!(
        StdIds::read_owner(&mut reader, BodyOwner::TopLevel),
        Err(CodecError::Invalid)
    );
}

#[test]
fn an_empty_span_is_accepted_and_a_reversed_one_is_not() {
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/File.mr", "/* é */")]);
    let ids = StdIds::new(&db, project).unwrap();
    let read = |start: u32, end: u32| {
        let mut bytes = Vec::new();
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(start.to_le_bytes());
        bytes.extend(end.to_le_bytes());
        ids.read_span(&mut Decoder::new(&bytes, 1024).unwrap())
    };
    for at in [0_u32, 3, 7] {
        let span = read(at, at).unwrap();
        assert_eq!(span.range, TextRange::empty(size(at)));
        let mut writer = Encoder::new(1024);
        ids.write_span(&mut writer, span).unwrap();
        let bytes = writer.finish();
        let mut reader = Decoder::new(&bytes, 1024).unwrap();
        assert_eq!(ids.read_span(&mut reader).unwrap(), span);
    }
    assert_eq!(read(3, 2), Err(CodecError::Invalid));
    assert_eq!(read(7, 6), Err(CodecError::Invalid));
}

#[test]
fn an_item_of_another_project_or_file_has_no_kind() {
    let db = TestDb::isolated();
    let source = "struct A { }";
    let project = db.std_project(&[("src/File.mr", source)]);
    let other = db.std_project(&[("src/File.mr", source)]);
    let file = project.files(&db)[0];
    let other_file = other.files(&db)[0];
    let outside = db.file("src/Outside.mr", source);
    let item = item_tree(&db, file).items().next().unwrap().0;
    let ids = StdIds::new(&db, project).unwrap();
    let kind = |project, file| {
        ids.item_kind(ItemId {
            project,
            file,
            item,
        })
    };
    assert_eq!(kind(project, file), Ok(ItemKind::Struct));
    assert_eq!(kind(other, file), Err(CodecError::Invalid));
    assert_eq!(kind(project, other_file), Err(CodecError::Invalid));
    assert_eq!(kind(project, outside), Err(CodecError::Invalid));
}

#[test]
fn unsupported_nesting_is_bounded_at_exactly_the_depth_limit() {
    let db = TestDb::isolated();
    let ids = StdIds::new(&db, db.embedded_std()).unwrap();
    let wrap = |ty| {
        Ty::Unsupported(Unsupported {
            construct: Construct::Array,
            item: None,
            parts: vec![ty],
        })
    };
    let with_depth = |depth| (1..depth).fold(Ty::String, |ty, _| wrap(ty));
    let at_limit = with_depth(32);
    let mut writer = Encoder::new(1024);
    ids.write_type(&mut writer, &at_limit).unwrap();
    let valid = writer.finish();
    let mut reader = Decoder::new(&valid, 1024).unwrap();
    assert_eq!(ids.read_type(&mut reader).unwrap(), at_limit);
    assert_eq!(reader.finish(), Ok(()));
    assert_eq!(
        ids.write_type(&mut Encoder::new(1024), &with_depth(33)),
        Err(CodecError::Limit)
    );
    let mut too_deep = vec![4, 6, 0, 1, 0, 0, 0];
    too_deep.extend(valid);
    let mut reader = Decoder::new(&too_deep, 1024).unwrap();
    assert_eq!(ids.read_type(&mut reader), Err(CodecError::Limit));
}

#[test]
fn a_type_item_must_be_of_the_kind_its_tag_names() {
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/Items.mr", "struct S {} class C {}")]);
    let ids = StdIds::new(&db, project).unwrap();
    let file = project.files(&db)[0];
    let mut items = item_tree(&db, file).items().map(|(item, _)| ItemId {
        project,
        file,
        item,
    });
    let (structure, class) = (items.next().unwrap(), items.next().unwrap());
    let unsupported = |construct, item| {
        Ty::Unsupported(Unsupported {
            construct,
            item,
            parts: Vec::new(),
        })
    };
    let wrong = [
        Ty::Struct(class),
        unsupported(Construct::Generic, Some(class)),
        unsupported(Construct::Class, Some(structure)),
        unsupported(Construct::Class, None),
        unsupported(Construct::Array, Some(structure)),
    ];
    for ty in &wrong {
        assert_eq!(
            ids.write_type(&mut Encoder::new(1024), ty),
            Err(CodecError::Invalid),
            "{ty:?}"
        );
    }
    let mut struct_bytes = Encoder::new(1024);
    ids.write_item(&mut struct_bytes, structure).unwrap();
    let mut class_bytes = Encoder::new(1024);
    ids.write_item(&mut class_bytes, class).unwrap();
    let (struct_item, class_item) = (struct_bytes.finish(), class_bytes.finish());
    let read = |bytes: Vec<u8>| ids.read_type(&mut Decoder::new(&bytes, 1024).unwrap());
    let tagged = |tag: &[u8], item: &[u8]| [tag, item].concat();
    assert_eq!(read(tagged(&[3], &struct_item)), Ok(Ty::Struct(structure)));
    assert_eq!(read(tagged(&[3], &class_item)), Err(CodecError::Invalid));
    let unsupported_with = |construct: u8, item: &[u8], some: bool| {
        let mut bytes = vec![4, construct, u8::from(some)];
        bytes.extend(item);
        bytes.extend([0, 0, 0, 0]);
        bytes
    };
    assert!(read(unsupported_with(2, &class_item, true)).is_ok());
    assert_eq!(
        read(unsupported_with(2, &struct_item, true)),
        Err(CodecError::Invalid)
    );
    assert_eq!(
        read(unsupported_with(2, &[], false)),
        Err(CodecError::Invalid)
    );
    assert_eq!(
        read(unsupported_with(6, &struct_item, true)),
        Err(CodecError::Invalid)
    );
}

#[test]
fn declaration_walk_finds_functions_inside_is_and_match_patterns() {
    let db = TestDb::isolated();
    let project = db.std_project(&[(
        "src/Patterns.mr",
        r#"
        public F(value: int): int {
            let a = value is > (() => { P(): int => 1; return 2; })();
            let b = match (value) { > (() => { Q(): int => 1; return 2; })() => 1, _ => 0 };
            return 0;
        }
    "#,
    )]);
    let file = project.files(&db)[0];
    let owner = crate::body_owners(&db, file)[0];
    let hir = crate::body(&db, file, owner);
    let names: Vec<_> = local_declarations(hir)
        .iter()
        .map(|entry| hir.locals[entry.function.local].name.as_str())
        .collect();
    assert_eq!(names, ["P", "Q"]);
}
