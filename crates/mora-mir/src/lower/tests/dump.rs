//! The MIR dump of a file.

use super::*;

#[test]
fn mir_dump_prints_every_body_in_order() {
    let lowered = lowered("struct P {\n    public X: int;\n}\nOne(): int => 1;\nlet x = One();\n");
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    let top = lowered.dump("top-level");
    let one = lowered.dump("One");
    assert_eq!(dump, format!("{top}\n{one}"));
}

#[test]
fn mir_dump_of_a_file_without_code_is_empty() {
    let lowered = lowered("struct P {\n    public X: int;\n}\n");
    assert_eq!(mir_dump(&lowered.db, lowered.project, lowered.file), "");
}

#[test]
fn the_dump_docs_show_a_real_body() {
    let lowered = lowered(
        "Clamp(n: int): int {\n    var acc = n;\n    if (acc < 0) {\n        acc = 0;\n    }\n    \
         return acc;\n}\n",
    );
    let docs: String = include_str!("../../dump.rs")
        .lines()
        .map_while(|line| line.strip_prefix("//!"))
        .map(|line| format!("{}\n", line.strip_prefix(' ').unwrap_or(line)))
        .collect();
    let example = docs
        .split_once("```text\n")
        .and_then(|(_, rest)| rest.split_once("```"))
        .map(|(example, _)| example)
        .expect("the example of the module docs");
    assert_eq!(example, lowered.dump("Clamp"));
}

#[test]
fn mir_dump_writes_a_line_for_each_owner_lowered_later() {
    let lowered = lowered(LOWERED_LATER);
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    let one = lowered.dump("One");
    assert_eq!(
        dump,
        format!(
            "// UsersApi.P.Get: not lowered until M2.1\n\n\
             // UsersApi.P.S: not lowered until M3.13\n\n\
             const UsersApi.P.C: int = 2;\n\n\
             // UsersApi.P: not lowered until M2.1\n\n\
             // UsersApi.P.-: not lowered until M3.6\n\n\
             {one}"
        )
    );
}

#[test]
fn mir_dump_writes_a_line_for_each_constant() {
    let lowered = lowered(
        "struct Q {\n    public A: int;\n    public B: (int, bool);\n}\n\
         const T: (int, string) = (1, \"a\");\n\
         const K: Q = new Q { A = 1, B = (2, true) };\n\
         const W: int = default;\n",
    );
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    assert_eq!(
        dump,
        "const UsersApi.T: (int, string) = (1, \"a\");\n\n\
         const UsersApi.K: Q = UsersApi.Q{struct UsersApi.Q}(1, (2, true));\n\n\
         // UsersApi.W: not lowered until M3.12\n"
    );
}

#[test]
fn mir_dump_of_a_constant_without_a_value_is_an_internal_error() {
    // Constant evaluation reports the error, which stops the build first.
    let lowered = lowered("const D: int = 1 / 0;\n");
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        mir_dump(&lowered.db, lowered.project, lowered.file);
    }))
    .expect_err("an internal error");
    assert_eq!(
        panic.downcast_ref::<String>().map(String::as_str),
        Some("internal error lowering UsersApi.D: a constant without a value")
    );
}

/// A file with an owner of each kind whose body, signature or local
/// function a later milestone lowers, and a function that this one lowers.
const LATER_SIGNATURES: &str = "union U { A, B;\n    Get: int => 1;\n}\n\
     interface I {\n    Get: int => 1;\n}\n\
     class C {}\nstruct B<T> {}\nenum E { A, B }\n\
     struct S {\n    X: C = new C();\n}\n\
     ClassParam(c: C) {}\nClassReturn(): C => new C();\n\
     ArrayParam(a: int[]) {}\nTupleParam(t: (int, int[])) {}\n\
     OptionParam(a: int?) {}\nFuncParam(f: (int) => int) {}\n\
     GenericParam(b: B<int>) {}\nEnumParam(e: E) {}\nUnionParam(u: U) {}\n\
     InterfaceParam(i: I) {}\nAnyParam(i: any I) {}\nWeakParam(w: weak C) {}\n\
     GenericLocal() {\n    G<T>(x: T): T => x;\n}\n\
     UnusedGenericLocal() {\n    G<T>() {}\n    G<int>();\n}\n\
     NestedGenericLocal() {\n    G() {\n        H<T>() {}\n    }\n}\n\
     AsyncLocal() {\n    async G() {}\n}\n\
     ClassLocal() {\n    G(c: C) {}\n}\n\
     One(): int => 1;\n";

#[test]
fn mir_dump_writes_a_line_for_each_signature_lowered_later() {
    let lowered = lowered(LATER_SIGNATURES);
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    let one = lowered.dump("One");
    assert_eq!(
        dump,
        format!(
            "// UsersApi.U.Get: not lowered until M3.1\n\n\
             // UsersApi.I.Get: not lowered until M3.10\n\n\
             // UsersApi.S.X: not lowered until M2.1\n\n\
             // UsersApi.ClassParam: not lowered until M2.1\n\n\
             // UsersApi.ClassReturn: not lowered until M2.1\n\n\
             // UsersApi.ArrayParam: not lowered until M2.3\n\n\
             // UsersApi.TupleParam: not lowered until M2.3\n\n\
             // UsersApi.OptionParam: not lowered until M3.5\n\n\
             // UsersApi.FuncParam: not lowered until M2.11\n\n\
             // UsersApi.GenericParam: not lowered until M3.9\n\n\
             // UsersApi.EnumParam: not lowered until M3.2\n\n\
             // UsersApi.UnionParam: not lowered until M3.1\n\n\
             // UsersApi.InterfaceParam: not lowered until M3.10\n\n\
             // UsersApi.AnyParam: not lowered until M3.11\n\n\
             // UsersApi.WeakParam: not lowered until M2.10\n\n\
             // UsersApi.GenericLocal: not lowered until M3.9\n\n\
             // UsersApi.UnusedGenericLocal: not lowered until M3.9\n\n\
             // UsersApi.NestedGenericLocal: not lowered until M3.9\n\n\
             // UsersApi.AsyncLocal: not lowered until M6.2\n\n\
             // UsersApi.ClassLocal: not lowered until M2.1\n\n\
             {one}"
        )
    );
}
