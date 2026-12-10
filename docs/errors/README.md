# Error code pages

Every diagnostic code has an entry in the registry, `crates/mora-diag/src/registry.rs`. A code that the compiler reports, a UI test expects or an example names also has a page here, `MRnnnn.md`, that explains it. §17.6 of the spec describes the rules. `mora explain MRnnnn` will print the page once the command exists (M7).

## Adding a code

1. Pick the next free number in the range for its kind. The ranges are in §17.6 and in `RANGES` in the registry.
2. Name the code in the spec, in the section that defines the rule it enforces.
3. Add it to the `registry!` list in `crates/mora-diag/src/registry.rs`, in numeric order, with a one-line summary in lower case.
4. Report it from the compiler as `mora_diag::codes::MRnnnn`, written out in full at each use. The check rejects `Code::new`, braced imports and glob imports of `codes` outside `mora-diag`, because they hide uses.
5. Add the page below, named after the code.
6. Run `cargo xtask error-codes`.

The check fails when a used code has no page, a page has no registered code, a code sits outside its range, the registry and the spec disagree, a page holds an indented code block or a fenced block without its closing fence, or a crate names a code in a way the check cannot follow.

A few codes are about input that cannot be written as Mora source: bytes that are not UTF-8 (`MR0001`), a file of 4 GiB or more (`MR0003`), a link or special file in the project (`MR0507`) and a project with too many entries under `src/` (`MR0509`). Their pages show that input in a `text` block under `## Failing example`, in hex, as a size or as a description of the file, and have no `mora` block there; their fixed example is an ordinary one. `NOT_TEXT` in `xtask/src/error_codes.rs` lists these codes, and the check fails when a listed page has a `mora` failing example or another page has a `text` one.

An example is one file, the entry file of an app named `app`, whose root namespace is `App`. An example that needs several files splits itself with `//@ file src/...` lines, and `//@ manifest` lines can set `kind = 'lib'` in its project manifest; `tests/ui/README.md` describes these lines.

## Page template

The page has a title, a short explanation, and two sections in this order. The failing example's first line names the code it must report (`// error:` for errors, `// warning:` for warnings and lints). The fixed example's first line gives the output it must print. `cargo xtask error-codes` checks these first lines and the layout; `cargo xtask spec-examples` compiles and runs both examples (§20.4); while the compiler cannot build them yet, list their ids (`MRnnnn#1`, `MRnnnn#2`) in `tests/spec-examples.pending`.

````markdown
# MRnnnn: one-line summary, as in the registry

What the compiler found and why Mora rejects it, in two or three sentences.
Say what would go wrong at run time, not which rule was broken.

What to write instead, in a short paragraph.

## Failing example

```mora
// error: MRnnnn
...
```

## Fixed example

```mora
// expect: ...
...
```
````
