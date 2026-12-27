# Run tests

Each `.mr` file here is a program (§20.1). Its `// expect:` lines give its standard output, one line each, its `// stderr:` lines give its standard error the same way (empty when there are none), and an optional `// exit:` line gives its exit code, 0 by default:

```mora
// expect: 3
Console.WriteLine(1 + 2);
```

The program runs in the dev and in the release profile, and every line holds for both. A line that holds for one profile only names it after the marker, as `// expect[release]:`, `// stderr[dev]:` or `// exit[dev]:`. The `// expect:` and `// stderr:` lines that hold in a profile, plain or marked, are its output in the order they are written. A profile has one exit code, so a plain `// exit:` line and one marked for a profile, or two lines for the same profile, are an error. An overflow of `+` panics in a debug build and wraps in a release one (§7.12), so `overflow.mr` states both:

```mora
// expect: before
// exit[dev]: 101
// stderr[dev]: panic at src/Program.mr:8:11: arithmetic overflow: 2147483647 + 1
// expect[release]: -2147483648
```

The harness first compiles the program, which must report no error, and compares the text form of its HIR and of its MIR with the `.hir` and `.mir` files beside it. Then it runs the program in each profile through the JIT, in a child runner process because a panic exits the process, and through an executable built ahead of time and linked with the development toolchain (§14.14), in a folder of its own under cargo's temporary folder that is removed after the run. It compares each run's standard output, standard error and exit code with the ones expected in that profile, and those of the executable with the JIT's in the same profile, which must agree. The runner of the release runtime is `jit-runner` and that of the debug runtime `jit-runner-debug`, and a case runs in the runner of the runtime its profile selects, the debug one in the dev profile unless the case's manifest sets `runtime` (§17.4); cargo cannot build the runtime both ways in one build, so the suite first builds `jit-runner-debug` with a `cargo build` of its own, into the same target folder. The toolchain is what `cargo xtask sysroot` and `cargo xtask runtime` install into `target/sysroot` (or `$CARGO_TARGET_DIR/sysroot`); without it the suite fails at once with the commands to run. While the compiler has no backend, compiling and the two snapshots are the whole test. A program that reports errors has neither snapshot.

Set `MORA_RUN_TARGET` to a pinned guest and `MORA_RUN_EMULATOR` to the absolute path of its emulator. `cargo xtask sysroot --guest <name>` rejects unpinned names and lists the guests it pins. The suite runs only the executables built ahead of time, in both profiles. The pinned guest is `riscv64gc-linux`, which runs under `qemu-riscv64`. A guest suite fails if no case runs.

Use `// skip[<arch>]: <reason>` to omit both profiles on a backend with that architecture. Give a nonempty reason and use the `arch` of a built-in target, once per architecture. For example, `large_frame_overflow.mr` skips `riscv64` because of the probe order in §13.10. The harness still checks the snapshots. A case that skips every backend and passes those checks counts as skipped.

Every program depends on the standard library embedded in the toolchain (`std/`), as every compilation does. In the HIR, a local is `name#n`, and a name that is not a local is followed by what it names in braces, as `Console{struct Std.Console}`, `WriteLine{overloads Std.Console.WriteLine}` or `X{field App.Point.X}`. An operand that is itself an operation is in parentheses.

The MIR is one function per body (`fn name(params) -> type { ... }`), each a list of typed locals and numbered basic blocks, `bb0`, `bb1` and so on, without gaps. A block is a list of statements ending in one terminator: `goto bbN;`, `switch`, `return;`, a call, or `unreachable;` where control never gets. Every statement ends in `// line:col`, the place in the source it comes from. A local keeps its HIR number (`x#0`), `this` is the receiver and an unnamed temporary is `_n`, where `_0` is the return value. A real constant always has a decimal point (`5.0`), so it reads differently from an integer.

A body that a later milestone of the roadmap lowers, such as a getter, a constructor or a function with a class type in its signature, is one line in place of its function: `// App.Point.Length: not lowered until M2.1`, the owner's name and the milestone.

A constant is one line, `const App.Size: int = 8;`, with the value constant evaluation computed (§14.6); a struct or tuple value prints as the values of its fields. A read of a scalar constant is that value. A program reads a struct or tuple constant as `read Name` in its own project or `read Util.Name` from another project. It reads an omitted aggregate argument as `read the default value of p in F`.

- `copy x` reads a place and leaves it usable. `move x` hands it over.
- `&in x` and `&ref x` borrow a place, to read it or to change it. `(*x)` is the place a borrow `x` points to, so a parameter `n: int` is read as `copy (*n#0)`.
- `(T)a` converts a number to `T` as the source wrote it. `(implicit T)a` is a conversion the compiler inserted because every value fits, such as `int` to `long`.
- `call f(args) -> bbN;` calls `f` and continues in `bbN`; `x = call ...` stores the result. `-> !` marks a call that does not return.
- `App.Point{struct App.Point}(a, b)` builds a struct from the values of its instance fields, in the order they are declared; `(a, b)` builds a tuple. `App.Point{struct App.Point}.Y{init}` is the initializer of the field `Y`, called for a field that `new` leaves out.
- `App.extension(int).Twice{extension App.extension(int).Twice}` is a member of an extension block (§6.9), named after its namespace, the block's receiver type and its own name. Its receiver is its first argument, passed by the mode the block gives it, as a method's is, and the read of an extension getter is a call of it.
- `Std.Console.WriteLine{fn Std.Console.WriteLine}` is a function of the standard library, called as any other function. The snapshots show only the bodies of the program's own file, not those of the standard library.
- An interpolated string `$"text{a}"` is a series of calls of the standard library's `Formatter`: each hole is evaluated first, in source order, into a temporary; then `Std.Formatter.Begin` takes the length of the literal parts and the number of holes, one `Write` per part, in order, writes a literal part or a hole by the overload of its type, and `Finish` gives the string, with no other code between them.
- A local function is named after its owner, `Owner.Local`. When one owner has several local functions with the same name, the second is `Owner.Local#2`, the third `Owner.Local#3`, in the order of the text.

After a change to the HIR or the MIR, update the snapshots and review the diff:

```sh
cargo test -p mora-testkit --test run -- --bless [filter...]
```

`--bless` writes both snapshots, and removes one that is empty, instead of comparing. Filters run only the cases whose path contains one of them.
