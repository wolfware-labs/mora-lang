//! Work budgets for parser lookahead.

use super::counted;

fn reads_scale_linearly(name: &str, input: impl Fn(usize) -> String) {
    let reads = |n| counted(&input(n), |input, _| input.reads.get()).1;
    let small = reads(2_000);
    let large = reads(8_000);
    assert!(
        small > 0 && large <= 5 * small,
        "{name}: {small} then {large} reads"
    );
}

#[test]
fn calls_and_open_groups() {
    for line in [
        "a(;",
        "a();",
        "(a<",
        "x is (a,",
        "{ x = (c }\n",
        "{ x = match (c }\n",
    ] {
        reads_scale_linearly(line, |n| line.repeat(n));
    }
    reads_scale_linearly("do while", |n| {
        format!("F() {{\n{}}}\n", "    { do while (c }\n".repeat(n))
    });
}
