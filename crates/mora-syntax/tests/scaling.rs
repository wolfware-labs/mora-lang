//! Release measurements of parser recovery and raw strings on a quiet machine.
//! The unit tests count work independently of scheduling.

use std::hint::black_box;
use std::time::{Duration, Instant};

fn assert_scales_linearly(name: &str, input: impl Fn(usize) -> String) {
    let small = input(2_000);
    let large = input(8_000);
    let run = |text: &str, count| {
        let start = Instant::now();
        for _ in 0..count {
            black_box(mora_syntax::parse(black_box(text)));
        }
        start.elapsed()
    };
    let mut count = 1;
    let mut ratios = [0.0; 5];
    for ratio in &mut ratios {
        let elapsed = loop {
            let elapsed = run(&small, count);
            if elapsed >= Duration::from_millis(40) {
                break elapsed;
            }
            count *= 2;
        };
        *ratio = run(&large, count).as_secs_f64() / elapsed.as_secs_f64();
    }
    let first = ratios[0];
    ratios.sort_by(f64::total_cmp);
    let median = ratios[2];
    eprintln!("row {name} first {first:.2} median {median:.2} five pairs {ratios:.2?}");
    assert!(
        median <= 8.0,
        "{name} grew {median:.2} times on four times the input"
    );
}

macro_rules! measure {
    ($name:ident, $input:expr) => {
        #[test]
        #[cfg_attr(coverage, ignore)]
        #[cfg_attr(not(coverage), ignore = "release measurement on a quiet machine")]
        fn $name() {
            assert_scales_linearly(stringify!($name), $input);
        }
    };
}

measure!(unclosed_calls, |n| "a(;".repeat(n));
measure!(calls, |n| "a();".repeat(n));
measure!(patterns, |n| "x is(;".repeat(n));
measure!(types, |n| "a<".repeat(n));
measure!(wide_types, |n| "F<a,a,a,a,a,a,a,a,".repeat(n / 2));
measure!(closed_types, |n| format!(
    "{}a b{}",
    "F<".repeat(n / 2),
    ">".repeat(n / 2)
));
measure!(extern_run, |n| format!("F() {{\n{}", "extern ".repeat(n)));
measure!(questions, |n| "a? ".repeat(n));
measure!(member_dots, |n| format!("class C {{ {}", "a.".repeat(n)));
measure!(plain_brace_pairs_open, |n| format!(
    "$\"{}\"",
    "{{".repeat(n)
));
measure!(plain_brace_pairs_close, |n| format!(
    "$\"{}\"",
    "}}".repeat(n)
));
measure!(short_closing_brace_run, |n| format!(
    "{}`{}{}",
    "$".repeat(n),
    "{".repeat(n),
    "}".repeat(n - 1)
));
measure!(raw_holes, |n| format!("$`\n{}`", "{a}\n".repeat(n)));
measure!(nested_raw_shared_line, |n| format!(
    "{}a\n{}{}",
    "$`\n{".repeat(n),
    " ".repeat(n),
    "}`".repeat(n)
));
measure!(nested_raw_lines, |n| format!(
    "{}a{}",
    "$`\n{".repeat(n),
    "}\n`".repeat(n)
));
measure!(nested_raw_inline, |n| format!(
    "{}a{}",
    "$`{".repeat(n),
    "}`".repeat(n)
));
