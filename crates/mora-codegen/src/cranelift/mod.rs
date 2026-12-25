//! The Cranelift backend (§14.13): object files for every built-in target,
//! and the JIT on the host.

mod aggregates;
mod checks;
mod constants;
mod dwarf;
mod function;
mod observer;
mod ops;
mod runtime;
mod strings;

use std::fmt;
use std::str::FromStr;

use cranelift_codegen::ir::{AbiParam, Function, InstBuilder, Signature, UserFuncName, types};
use cranelift_codegen::isa::{self, CallConv as IsaCallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module, ModuleError, default_libcall_names};
use cranelift_object::object::write::SymbolId;
use cranelift_object::{ObjectBuilder, ObjectModule};
use mora_hir::{Primitive, Ty, item_tree};
use mora_mir::{Body, LocalId, TerminatorKind};
use mora_span::Db;
use mora_target::{CallConv, Endian, ObjectFormat, Target};
use target_lexicon::{
    Aarch64Architecture, Architecture, BinaryFormat, Environment, OperatingSystem,
    Riscv64Architecture, Triple,
};

use self::observer::{Keeps, Lines, Location, NoObserver, ObjectObserver, Observer};
use self::runtime::{Call, Files, Runtime};
use crate::abi::FnAbi;
use crate::error::CodegenError;
use crate::jit::JitProgram;
use crate::layout::{Layout, Layouts};
use crate::program::{ExternFunction, FunctionId, Program};
use crate::{Backend, JitBackend, Optimize, Settings};

/// The symbol of the function the runtime's `main` calls (§13.8).
pub(crate) const MAIN: &str = "__mora_main";

/// The Cranelift code generator.
pub struct Cranelift;

impl Backend for Cranelift {
    fn object(
        &self,
        program: &Program<'_>,
        target: &Target,
        settings: &Settings,
    ) -> Result<Vec<u8>, CodegenError> {
        object(program, target, settings, false).map(|(bytes, _)| bytes)
    }
}

impl Cranelift {
    /// The object file of `program` for `target`, as [`Backend::object`]
    /// writes it, and the text of the Cranelift IR it was compiled from:
    /// each function under a `; <symbol>` comment, in the order they were
    /// defined and the entry `__mora_main` last (§14.13).
    ///
    /// # Errors
    ///
    /// As [`Backend::object`].
    pub fn object_with_clif(
        &self,
        program: &Program<'_>,
        target: &Target,
        settings: &Settings,
    ) -> Result<(Vec<u8>, String), CodegenError> {
        let (bytes, clif) = object(program, target, settings, true)?;
        Ok((bytes, clif.unwrap_or_default()))
    }
}

/// The object file of `program`, and the text of its IR when `clif`.
fn object(
    program: &Program<'_>,
    target: &Target,
    settings: &Settings,
    clif: bool,
) -> Result<(Vec<u8>, Option<String>), CodegenError> {
    // Cranelift's object writer lacks the COFF relocations of its
    // position-independent sequences on aarch64 (see `data_symbol`), so
    // a COFF object holds absolute addresses, which the linker's base
    // relocations adjust.
    let isa = isa(
        target,
        *settings,
        target.object_format != ObjectFormat::Coff,
    )?;
    let builder = ObjectBuilder::new(isa.clone(), "mora", default_libcall_names())
        .map_err(cranelift_error)?;
    let mut module = ObjectModule::new(builder);
    let layouts = Layouts::new(program.db(), target);
    // Linux and macOS objects carry unwind tables whatever the profile
    // says (§13.7): a COFF object has none yet.
    let unwind = matches!(
        target.object_format,
        ObjectFormat::Elf | ObjectFormat::Macho
    );
    let keeps = Keeps {
        unwind,
        lines: unwind && settings.line_tables,
        clif,
    };
    let mut lowering = *settings;
    // CLIF prints source locations even when the object has no line tables.
    lowering.line_tables = keeps.lines || (keeps.clif && settings.line_tables);
    let mut observer = ObjectObserver::new(keeps);
    let files = Files::for_program(program);
    define_program(
        &mut module,
        program,
        &files,
        &layouts,
        lowering,
        &mut observer,
    )?;
    let product = module.finish();
    let (functions, clif) = observer.finish();
    let symbols: Vec<SymbolId> = functions
        .iter()
        .map(|function| product.function_symbol(function.id))
        .collect();
    let mut object = product.object;
    let inputs = dwarf::Inputs {
        isa: &*isa,
        db: program.db(),
        files: &files,
    };
    dwarf::write(&mut object, &inputs, &symbols, &functions)?;
    let bytes = object.write().map_err(cranelift_error)?;
    Ok((bytes, clif))
}

impl JitBackend for Cranelift {
    fn jit(&self, program: &Program<'_>, settings: &Settings) -> Result<JitProgram, CodegenError> {
        let target = Target::host().map_err(unsupported_host)?;
        runtime_defines_imports(program)?;
        let isa = isa(&target, *settings, false)?;
        let mut jit = JitProgram::new(JITModule::new(jit_builder(isa)));
        let layouts = Layouts::new(program.db(), &target);
        let files = Files::for_program(program);
        let mut lowering = *settings;
        // The JIT discards source locations when it finalizes the code.
        lowering.line_tables = false;
        define_program(
            jit.module_mut(),
            program,
            &files,
            &layouts,
            lowering,
            &mut NoObserver,
        )?;
        jit.module_mut()
            .finalize_definitions()
            .map_err(cranelift_error)?;
        Ok(jit)
    }
}

/// A JIT that resolves the runtime's entry points to the ones linked into this
/// process.
fn jit_builder(isa: OwnedTargetIsa) -> JITBuilder {
    let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
    for (name, address) in mora_rt::jit_symbols() {
        builder.symbol(name, address);
    }
    builder
}

/// Checks that the runtime linked into this process defines every import of
/// `program`: the JIT must reach the runtime's entry points and nothing else
/// the process holds under the same name.
///
/// # Errors
///
/// [`CodegenError::Cranelift`] naming the first import the runtime lacks,
/// which only a mistake in `Std` gives.
fn runtime_defines_imports(program: &Program<'_>) -> Result<(), CodegenError> {
    let symbols = mora_rt::jit_symbols();
    for import in program.imports() {
        let name = &import.name;
        if !symbols.iter().any(|(known, _)| known == name) {
            return Err(CodegenError::Cranelift(format!(
                "the runtime has no function `{name}`"
            )));
        }
    }
    Ok(())
}

/// The Cranelift calling convention of `target`'s C convention (§13.7).
///
/// # Errors
///
/// [`CodegenError::UnsupportedTarget`] for a target Cranelift cannot
/// generate for: WebAssembly objects, pointers other than 64 bits wide, and
/// 32-bit Arm.
fn call_conv(target: &Target) -> Result<IsaCallConv, CodegenError> {
    if target.object_format == ObjectFormat::Wasm {
        return Err(unsupported(
            target,
            "Cranelift writes no WebAssembly objects",
        ));
    }
    if target.pointer_width != 64 {
        return Err(unsupported(target, "pointers must be 64 bits wide"));
    }
    match target.call_conv {
        CallConv::Sysv64 | CallConv::Aapcs64 | CallConv::Lp64d => Ok(IsaCallConv::SystemV),
        CallConv::AppleAapcs64 => Ok(IsaCallConv::AppleAarch64),
        // Cranelift's `WindowsFastcall` is Microsoft's convention on both x64
        // and arm64.
        CallConv::Win64 | CallConv::WinArm64 => Ok(IsaCallConv::WindowsFastcall),
        CallConv::Aapcs => Err(unsupported(
            target,
            "Cranelift generates no 32-bit Arm code",
        )),
    }
}

/// Checks, before Cranelift sees `triple`, that every field of it is one the
/// backend accepts and agrees with `target` (§13.7): Cranelift generates code
/// and writes objects from the triple, while layouts and `@Cfg` follow the
/// description (§19.4 rule 2). The fields are checked in order:
///
/// - the architecture is `x86_64`, `aarch64`, `riscv64gc` or `riscv64a23`,
///   its instruction set is the description's `arch`, and the description's
///   `endian` is `little`, as all four are;
/// - the vendor is any, since Cranelift never reads it;
/// - the operating system is `linux`, `darwin` without a version, `macosx`
///   with or without one, or `windows` (only `linux` for riscv64), and is
///   the description's `os`, with `darwin` and `macosx` both `macos`;
/// - the environment is `gnu` or `musl` on Linux, `msvc`, `gnu` or
///   `gnullvm` on Windows, and none on macOS;
/// - the object format, stated or implied, is the operating system's own
///   (ELF, Mach-O or COFF) and the description's `object-format`.
///
/// Any other value is refused here, before Cranelift sees the triple, so
/// Cranelift never gets a value whose output nobody has checked. Pointers
/// are 64 bits wide on all four architectures, which [`call_conv`] requires
/// of the description already.
///
/// # Errors
///
/// [`CodegenError::UnsupportedTarget`] for the first field that fails,
/// naming the triple's value and either what the backend accepts or the
/// description's value.
fn check_triple(target: &Target, triple: &Triple) -> Result<(), CodegenError> {
    let text = &target.triple;
    let refused = |what: String, accepted: &str| {
        unsupported(
            target,
            format!(
                "the triple `{text}` {what}, which the backend does not accept; it accepts \
                 {accepted}"
            ),
        )
    };
    let disagrees = |what: String, field: &str, value: &str| {
        unsupported(
            target,
            format!("the triple `{text}` {what}, but `{field}` is {value}"),
        )
    };
    let riscv64 = matches!(triple.architecture, Architecture::Riscv64(_));
    let set = match triple.architecture {
        Architecture::X86_64 => "x86_64",
        Architecture::Aarch64(Aarch64Architecture::Aarch64) => "aarch64",
        Architecture::Riscv64(Riscv64Architecture::Riscv64gc | Riscv64Architecture::Riscv64a23) => {
            "riscv64"
        }
        other => {
            return Err(refused(
                format!("names the architecture {other}"),
                "x86_64, aarch64, riscv64gc and riscv64a23",
            ));
        }
    };
    if set != target.arch {
        return Err(disagrees(
            format!("names the instruction set {set}"),
            "arch",
            &target.arch,
        ));
    }
    if target.endian != Endian::Little {
        return Err(disagrees(
            "is little-endian".to_owned(),
            "endian",
            target.endian.name(),
        ));
    }
    let (os, format, object_format, environments, accepted) = match triple.operating_system {
        OperatingSystem::Linux => (
            "linux",
            BinaryFormat::Elf,
            ObjectFormat::Elf,
            &[Environment::Gnu, Environment::Musl][..],
            "gnu and musl",
        ),
        // Cranelift writes a `darwin` version, the kernel's, as the minimum
        // macOS version, and a `macosx` one as it is.
        OperatingSystem::Darwin(None) | OperatingSystem::MacOSX(_) if !riscv64 => (
            "macos",
            BinaryFormat::Macho,
            ObjectFormat::Macho,
            &[Environment::Unknown][..],
            "no environment",
        ),
        OperatingSystem::Windows if !riscv64 => (
            "windows",
            BinaryFormat::Coff,
            ObjectFormat::Coff,
            &[Environment::Msvc, Environment::Gnu, Environment::GnuLlvm][..],
            "msvc, gnu and gnullvm",
        ),
        // Cranelift writes riscv64 code only in ELF objects.
        other => {
            return Err(refused(
                format!("names the operating system {other}"),
                if riscv64 {
                    "only linux for riscv64"
                } else {
                    "linux, darwin without a version, macosx with or without one, and windows"
                },
            ));
        }
    };
    if os != target.os {
        return Err(disagrees(format!("is for {os}"), "os", &target.os));
    }
    if !environments.contains(&triple.environment) {
        let named = match triple.environment {
            Environment::Unknown => "no environment".to_owned(),
            other => format!("the environment {other}"),
        };
        return Err(refused(
            format!("names {named}"),
            &format!("{accepted} on {os}"),
        ));
    }
    if triple.binary_format != format {
        return Err(refused(
            format!("gives {} objects", triple.binary_format),
            &format!("{format} on {os}"),
        ));
    }
    if object_format != target.object_format {
        return Err(disagrees(
            format!("gives {format} objects"),
            "object-format",
            target.object_format.name(),
        ));
    }
    Ok(())
}

/// Cranelift's `opt_level` setting for `settings`.
fn opt_level(settings: Settings) -> &'static str {
    match settings.optimize {
        Optimize::None => "none",
        Optimize::Speed => "speed",
    }
}

/// The instruction set of `target`; `pic` asks for position-independent code,
/// which object files need and the JIT does not.
///
/// # Errors
///
/// [`CodegenError::UnsupportedTarget`] when Cranelift cannot generate for
/// the target, when the triple does not parse, holds a value the backend
/// does not accept or does not match the description (see
/// [`check_triple`]), or when the convention the triple implies is not the
/// one the description names.
fn isa(target: &Target, settings: Settings, pic: bool) -> Result<OwnedTargetIsa, CodegenError> {
    let call_conv = call_conv(target)?;
    let mut flags = settings::builder();
    flags
        .set("opt_level", opt_level(settings))
        .map_err(cranelift_error)?;
    flags
        .set("is_pic", if pic { "true" } else { "false" })
        .map_err(cranelift_error)?;
    // A result passed in two words is returned as two values.
    flags
        .enable("enable_multi_ret_implicit_sret")
        .map_err(cranelift_error)?;
    // A frame larger than a page touches its pages, inline, before it is
    // used (§13.10): from the top down on x86-64 and aarch64, so that a
    // stack overflow reaches the guard page instead of jumping past it; on
    // riscv64 a frame of four pages or more is probed from the bottom up.
    flags.enable("enable_probestack").map_err(cranelift_error)?;
    flags
        .set("probestack_strategy", "inline")
        .map_err(cranelift_error)?;
    let triple = Triple::from_str(&target.triple).map_err(|error| {
        unsupported(
            target,
            format!("`{}` is not a target triple: {error}", target.triple),
        )
    })?;
    check_triple(target, &triple)?;
    let isa = isa::lookup(triple)
        .map_err(|error| unsupported(target, error))?
        .finish(settings::Flags::new(flags))
        .map_err(cranelift_error)?;
    if isa.default_call_conv() != call_conv {
        return Err(unsupported(
            target,
            format!(
                "the triple implies the {} convention, not {call_conv}",
                isa.default_call_conv()
            ),
        ));
    }
    Ok(isa)
}

/// Declares and defines every function of `program` in `module`, then
/// `__mora_main`, which calls the entry point.
///
/// # Errors
///
/// [`CodegenError::TypeTooLarge`] when a struct of the project or the type
/// of a local takes more than 2^31 bytes, checked before anything is
/// generated; [`CodegenError::FrameTooLarge`] when the stack frame of a
/// function would pass 2^30 bytes, by its stack slots or once Cranelift
/// adds what it needs; and [`CodegenError::Cranelift`] when Cranelift
/// rejects a function otherwise.
///
/// # Panics
///
/// With an internal error for MIR that is not lowered yet, and for an entry
/// point with parameters or with a result other than `int` or a zero-sized
/// one (see [`Exit::of`]).
fn define_program<M: Module>(
    module: &mut M,
    program: &Program<'_>,
    files: &Files,
    layouts: &Layouts<'_>,
    settings: Settings,
    observer: &mut dyn Observer,
) -> Result<(), CodegenError> {
    let entry = program.function(program.entry());
    // Before the sizes, which need a layout of the result.
    let exit = Exit::of(entry.body, layouts);
    crate::size::check_structs(layouts, entry.key.project)?;
    crate::size::check_locals(layouts, program)?;
    let ids = define_functions(module, program, files, layouts, settings, observer)?;
    let call_conv = module.isa().default_call_conv();
    let mut signature = Signature::new(call_conv);
    signature.returns.push(AbiParam::new(types::I32));
    let main = module
        .declare_function(MAIN, Linkage::Export, &signature)
        .map_err(cranelift_error)?;
    let mut context = module.make_context();
    context.func.signature = signature;
    context.func.name = UserFuncName::user(0, main.as_u32());
    let entry_ref = module.declare_func_in_func(ids[program.entry().index()], &mut context.func);
    let mut function_context = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut function_context);
    let block = builder.create_block();
    builder.switch_to_block(block);
    builder.seal_block(block);
    let call = builder.ins().call(entry_ref, &[]);
    let code = match exit {
        Exit::Int => builder.inst_results(call)[0],
        Exit::Zero => builder.ins().iconst(types::I32, 0),
    };
    builder.ins().return_(&[code]);
    builder.finalize(module.isa().frontend_config());
    observer.before_compile(MAIN, &context.func);
    module
        .define_function(main, &mut context)
        .map_err(cranelift_error)?;
    let none = Lines {
        own: None,
        spans: &[],
    };
    compiled(module, &context, main, MAIN, observer, &none)
}

/// Tells `observer` that `context` holds the compiled function `id`, whose
/// symbol is `symbol`.
///
/// # Errors
///
/// [`CodegenError::Cranelift`] when the observer cannot get what it needs
/// from the code.
fn compiled<M: Module>(
    module: &M,
    context: &cranelift_codegen::Context,
    id: FuncId,
    symbol: &str,
    observer: &mut dyn Observer,
    lines: &Lines<'_>,
) -> Result<(), CodegenError> {
    let code = context
        .compiled_code()
        .ok_or_else(|| cranelift_error(format!("`{symbol}` has no compiled code")))?;
    observer.after_compile(id, symbol, code, module.isa(), lines)
}

/// Declares every function of `program` in `module`, then defines them.
/// Returns their ids, in the order of [`Program::functions`].
fn define_functions<M: Module>(
    module: &mut M,
    program: &Program<'_>,
    files: &Files,
    layouts: &Layouts<'_>,
    settings: Settings,
    observer: &mut dyn Observer,
) -> Result<Vec<FuncId>, CodegenError> {
    let runtime = Runtime::define(module, program, files, layouts)?;
    let call_conv = module.isa().default_call_conv();
    let pointer = module.isa().pointer_type();
    let mut declared = Vec::with_capacity(program.functions().len());
    for function in program.functions() {
        let abi = FnAbi::of(function.body, layouts);
        let signature = function::signature(&abi, call_conv, pointer);
        let id = module
            .declare_function(&function.symbol, Linkage::Local, &signature)
            .map_err(cranelift_error)?;
        declared.push((id, signature, abi));
    }
    let imports = declare_imports(module, program, layouts)?;
    let mut context = module.make_context();
    let mut function_context = FunctionBuilderContext::new();
    let ids: Vec<FuncId> = declared.iter().map(|(id, ..)| *id).collect();
    for (caller, (function, (id, signature, abi))) in
        (0u32..).zip(program.functions().iter().zip(&declared))
    {
        context.func.signature = signature.clone();
        context.func.name = UserFuncName::user(0, id.as_u32());
        let calls = call_targets(
            module,
            program,
            FunctionId(caller),
            &ids,
            &imports,
            layouts,
            &mut context.func,
        );
        let env = runtime.env(
            module,
            program,
            function,
            &mut context.func,
            settings,
            calls,
        );
        crate::size::check_temporaries(layouts, function)?;
        let spans = function::lower(
            &mut context.func,
            &mut function_context,
            function.body,
            layouts,
            abi,
            module.isa().frontend_config(),
            &env,
        );
        crate::size::check_frame(program.db(), function, &context.func)?;
        observer.before_compile(&function.symbol, &context.func);
        module
            .define_function(*id, &mut context)
            .map_err(|error| match error {
                // The stack slots fit, but with the spilled values, saved
                // registers and call arguments Cranelift adds, the frame
                // does not.
                ModuleError::Compilation(cranelift_codegen::CodegenError::ImplLimitExceeded) => {
                    crate::size::frame_too_large(program.db(), function)
                }
                error => cranelift_error(error),
            })?;
        let db = program.db();
        let (own, spans) = if observer.wants_lines() {
            let place = |span| {
                runtime
                    .source_location(db, span)
                    .map(|(file, line, column)| Location { file, line, column })
            };
            (
                place(function.body.span),
                spans.into_iter().map(place).collect(),
            )
        } else {
            (None, Vec::new())
        };
        let lines = Lines { own, spans: &spans };
        compiled(module, &context, *id, &function.symbol, observer, &lines)?;
        module.clear_context(&mut context);
    }
    Ok(ids)
}

/// An import of a program, declared in a module.
struct Imported {
    /// Its id in the module.
    id: FuncId,
    /// The layout of its result.
    result: Layout,
    /// Whether a call of it passes its place first (§13.7).
    site: bool,
}

/// The library whose `@NoReturn` imports take the place of their call first.
const RUNTIME_LIBRARY: &str = "mora_rt";

/// Declares each import of `program` in `module`, in the order of
/// [`Program::imports`], under the name its library gives it and with the
/// C signature of [`import_abi`].
///
/// # Errors
///
/// [`CodegenError::Cranelift`] when the module rejects a declaration.
///
/// # Panics
///
/// As [`import_abi`].
fn declare_imports<M: Module>(
    module: &mut M,
    program: &Program<'_>,
    layouts: &Layouts<'_>,
) -> Result<Vec<Imported>, CodegenError> {
    let db = program.db();
    let call_conv = module.isa().default_call_conv();
    let pointer = module.isa().pointer_type();
    let mut imported = Vec::with_capacity(program.imports().len());
    for import in program.imports() {
        let abi = import_abi(db, import, layouts, call_conv, pointer);
        let id = module
            .declare_function(&import.name, Linkage::Import, &abi.signature)
            .map_err(cranelift_error)?;
        imported.push(Imported {
            id,
            result: abi.result,
            site: abi.site,
        });
    }
    Ok(imported)
}

/// How a call of an import crosses into its library.
struct ImportAbi {
    /// Its C signature.
    signature: Signature,
    /// The layout of its result.
    result: Layout,
    /// Whether a call of it passes its place first (§13.7).
    site: bool,
}

/// How a program calls `import` (§13.9), in the C convention `call_conv`
/// of a target whose pointers have the type `pointer`: the pass modes of
/// [`FnAbi::of_signature`], after the file, its length, the line and the
/// column of the call for a `@NoReturn` import of `mora_rt` (§13.7).
///
/// # Panics
///
/// With an internal error for an import whose values would cross in words
/// or by a copy (`FnAbi::of_signature`).
fn import_abi(
    db: &dyn Db,
    import: &ExternFunction<'_>,
    layouts: &Layouts<'_>,
    call_conv: IsaCallConv,
    pointer: types::Type,
) -> ImportAbi {
    let (item, function) = (import.item, import.function);
    let declared = item_tree(db, item.file).item(item.item);
    let abi = FnAbi::of_signature(function, layouts);
    let library = declared
        .import
        .as_ref()
        .map(|attribute| attribute.lib.as_str());
    let site = function.no_return && library == Some(RUNTIME_LIBRARY);
    let place = [pointer, pointer, types::I32, types::I32];
    let leading: &[types::Type] = if site { &place } else { &[] };
    ImportAbi {
        signature: function::import_signature(leading, &abi, call_conv, pointer),
        result: layouts.of(&function.ret),
        site,
    }
}

/// The function each block of `caller`, a function of `program`, calls,
/// declared in `func`, with the layout of its result: `None` for a block that
/// ends in no call, or calls a function outside `program`. `ids` holds the
/// id of each function of `program`, and `imports` each of its imports.
fn call_targets<M: Module>(
    module: &mut M,
    program: &Program<'_>,
    caller: FunctionId,
    ids: &[FuncId],
    imports: &[Imported],
    layouts: &Layouts<'_>,
    func: &mut Function,
) -> Vec<Option<Call>> {
    let pic = module.isa().flags().is_pic();
    program
        .function(caller)
        .body
        .blocks
        .iter()
        .map(|block| {
            let TerminatorKind::Call { callee, .. } = &block.terminator.kind else {
                return None;
            };
            if let Some(index) = program.import(callee) {
                let import = &imports[index];
                let reference = module.declare_func_in_func(import.id, func);
                // As a call of the runtime's own entry points (`Runtime::env`).
                func.dfg.ext_funcs[reference].colocated = pic;
                return Some(Call {
                    func: reference,
                    result: import.result.clone(),
                    site: import.site,
                });
            }
            program.callee(caller, callee).map(|target| Call {
                func: module.declare_func_in_func(ids[target.index()], func),
                result: layouts
                    .of_local(&program.function(target).body.locals[LocalId::RETURN.index()].ty),
                site: false,
            })
        })
        .collect()
}

/// What `__mora_main` returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Exit {
    /// The entry point's `int` result.
    Int,
    /// 0, for an entry point with a zero-sized result.
    Zero,
}

impl Exit {
    /// The exit of the entry point `entry`.
    ///
    /// # Panics
    ///
    /// With an internal error for an entry point with parameters, whose
    /// `args` M2.3 brings with arrays, one that returns a `Result`, whose
    /// exit codes M3.7 brings, and one with another result that is neither
    /// `int` nor zero-sized, which the front end reports (`MR0120`): another type a
    /// later milestone gives meaning to among them.
    fn of(entry: &Body, layouts: &Layouts<'_>) -> Exit {
        let result = &entry.locals[LocalId::RETURN.index()].ty;
        if entry.params != 0 {
            function::fail(
                entry,
                "an entry point with parameters",
                mora_mir::SHARED_OBJECTS,
            )
        }
        match result.ty() {
            Ty::Primitive(Primitive::Int) => Exit::Int,
            // Until the standard library declares it, a `Result` is one of
            // its external types: those the front end takes for a `Result`.
            ty if ty.as_external().is_some() && mora_hir::is_entry_return(ty) => function::fail(
                entry,
                "an entry point that returns a `Result`",
                mora_mir::RESULTS,
            ),
            ty if !matches!(ty, Ty::Unsupported(_)) && layouts.of_local(result).size == 0 => {
                Exit::Zero
            }
            _ => function::broken(
                entry,
                "an entry point that returns a type other than `()`, `int` or a `Result`",
            ),
        }
    }
}

/// An error Cranelift reported.
fn cranelift_error(error: impl fmt::Display) -> CodegenError {
    CodegenError::Cranelift(error.to_string())
}

/// `target` is not supported, for `reason`.
fn unsupported(target: &Target, reason: impl fmt::Display) -> CodegenError {
    CodegenError::UnsupportedTarget {
        target: target.name.clone(),
        reason: reason.to_string(),
    }
}

/// The host has no built-in target.
fn unsupported_host(error: mora_target::Error) -> CodegenError {
    CodegenError::UnsupportedTarget {
        target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        reason: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::panic::AssertUnwindSafe;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use cranelift_codegen::settings::{OptLevel, ProbestackStrategy};
    use mora_hir::Construct;
    use mora_hir::test_support::{TestDb, library_row_id, unsupported_of};
    use mora_mir::LocalTy;
    use mora_target::{LinkerFlavor, builtin_names};
    use object::{Object, ObjectSection, ObjectSymbol};

    use super::*;
    use crate::test_util::{
        CHECKED_SETTINGS, WRAPPING_SETTINGS, app_of, app_with_std, build_object, child, doubling,
        func, jit, jit_with_std, object_of, only_in_child, symbol, x86_64,
    };

    /// A program with a string literal on the heap, whose data symbol
    /// reaches the relocations that differ by object format (see
    /// `data_symbol`).
    const HEAP_LITERAL: &str =
        "F(a: string): string => a + \"a literal of more than fifteen bytes\";\nF(\"\");\n";

    /// Asserts that `isa`, and an object of [`HEAP_LITERAL`], reject the
    /// built-in target `name`, once `change` has edited it, for `reason`.
    fn rejects_changed(name: &str, change: impl FnOnce(&mut Target), reason: &str) {
        let mut target = Target::builtin(name).unwrap();
        change(&mut target);
        let error = CodegenError::UnsupportedTarget {
            target: name.into(),
            reason: reason.into(),
        };
        assert_eq!(isa(&target, CHECKED_SETTINGS, true).err().unwrap(), error);
        assert_eq!(
            build_object(HEAP_LITERAL, &target, CHECKED_SETTINGS)
                .err()
                .unwrap(),
            error
        );
    }

    /// Memory from the system that records when it is freed, and is then
    /// left allocated, so that the test frees nothing itself.
    struct Recording {
        memory: cranelift_jit::SystemMemoryProvider,
        freed: Arc<AtomicBool>,
    }

    #[expect(
        unsafe_code,
        reason = "the trait's `free_memory` is an `unsafe` method"
    )]
    impl cranelift_jit::JITMemoryProvider for Recording {
        fn allocate(
            &mut self,
            size: usize,
            align: u64,
            kind: cranelift_jit::JITMemoryKind,
        ) -> std::io::Result<*mut u8> {
            self.memory.allocate(size, align, kind)
        }

        unsafe fn free_memory(&mut self) {
            self.freed.store(true, Ordering::SeqCst);
        }

        fn finalize(
            &mut self,
            branch_protection: cranelift_jit::BranchProtection,
        ) -> cranelift_module::ModuleResult<()> {
            self.memory.finalize(branch_protection)
        }
    }

    #[test]
    fn dropping_a_program_frees_its_memory() {
        let freed = Arc::new(AtomicBool::new(false));
        let target = Target::host().unwrap();
        let mut builder = jit_builder(isa(&target, CHECKED_SETTINGS, false).unwrap());
        builder.memory_provider(Box::new(Recording {
            memory: cranelift_jit::SystemMemoryProvider::new(),
            freed: Arc::clone(&freed),
        }));
        let mut jit = JitProgram::new(JITModule::new(builder));
        let db = TestDb::default();
        let project = app_of(&db, "Main(): int { return 7; }\n");
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let layouts = Layouts::new(&db, &target);
        let files = Files::for_program(&program);
        define_program(
            jit.module_mut(),
            &program,
            &files,
            &layouts,
            CHECKED_SETTINGS,
            &mut NoObserver,
        )
        .unwrap();
        jit.module_mut().finalize_definitions().unwrap();
        assert_eq!(jit.run_main(), 7);
        assert!(!freed.load(Ordering::SeqCst));
        drop(jit);
        assert!(freed.load(Ordering::SeqCst));
    }

    #[test]
    fn main_returning_int_is_the_exit_code() {
        assert_eq!(
            jit("Main(): int { return 7; }\n", CHECKED_SETTINGS).run_main(),
            7
        );
    }

    #[test]
    fn a_negative_exit_code_keeps_its_value() {
        assert_eq!(
            jit("Main(): int { return -1; }\n", CHECKED_SETTINGS).run_main(),
            -1
        );
    }

    #[test]
    fn top_level_statements_exit_with_zero() {
        assert_eq!(jit("let x = 1;\n", CHECKED_SETTINGS).run_main(), 0);
    }

    #[test]
    fn the_release_profile_returns_the_exit_code() {
        assert_eq!(
            jit("Main(): int { return 3; }\n", WRAPPING_SETTINGS).run_main(),
            3
        );
    }

    #[test]
    fn the_entry_is_callable_under_its_own_symbol() {
        let program = jit("Main(): int { return 7; }\n", CHECKED_SETTINGS);
        let main: extern "C" fn() -> i32 = func(&program, "Main");
        assert_eq!(main(), 7);
    }

    /// A standard library whose `Length` calls the runtime's
    /// `mora_rt_string_length` through an import.
    const LENGTH_STD: &str = "@Import(Lib = \"mora_rt\", Name = \"mora_rt_string_length\")\n\
                              internal extern Len(in s: string): int;\n\
                              public Length(s: string): int => Len(s);\n";

    #[test]
    fn a_call_of_an_import_reaches_the_runtime() {
        // An inline string and one on the heap, both passed by address.
        let text = "Main(): int => Std.Length(\"abcdef\") * 100 \
                    + Std.Length(\"more than fifteen bytes\");\n";
        for profile in [CHECKED_SETTINGS, WRAPPING_SETTINGS] {
            let program = jit_with_std(LENGTH_STD, text, profile).unwrap();
            assert_eq!(program.run_main(), 623, "{profile:?}");
        }
    }

    #[test]
    fn an_import_the_runtime_lacks_is_an_error() {
        // `strlen` is in the process, but not among the runtime's entry
        // points, so the JIT must not reach it either.
        for name in ["mora_rt_no_such_function", "strlen"] {
            let std = format!(
                "@Import(Lib = \"mora_rt\", Name = \"{name}\")\n\
                 internal extern Nope(in s: string): int;\npublic Call(): int => Nope(\"a\");\n"
            );
            let error = jit_with_std(&std, "Main(): int => Std.Call();\n", CHECKED_SETTINGS).err();
            let expected = format!("the runtime has no function `{name}`");
            assert_eq!(error, Some(CodegenError::Cranelift(expected)));
        }
    }

    #[test]
    fn coff_clif_prints_source_locations_only_with_line_tables() {
        let db = TestDb::default();
        let project = app_of(&db, "Main(): int => 3;\n");
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let target = Target::builtin("x86_64-windows").unwrap();
        for line_tables in [true, false] {
            let settings = Settings {
                line_tables,
                ..CHECKED_SETTINGS
            };
            let (_, clif) = Cranelift
                .object_with_clif(&program, &target, &settings)
                .unwrap();
            assert_eq!(
                clif.lines().any(|line| line.starts_with('@')),
                line_tables,
                "{clif}"
            );
        }
    }

    #[test]
    fn the_clif_of_an_object_is_what_each_function_was_compiled_from() {
        let db = TestDb::default();
        let project = app_of(&db, "G(): int => 2;\nMain(): int { return G(); }\n");
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let (bytes, clif) = Cranelift
            .object_with_clif(&program, &x86_64(), &CHECKED_SETTINGS)
            .unwrap();
        // The object is the one `Backend::object` writes.
        let plain = Cranelift
            .object(&program, &x86_64(), &CHECKED_SETTINGS)
            .unwrap();
        assert_eq!(bytes, plain);
        // One function per symbol, each under a comment with its symbol,
        // in the order they were defined and the entry last.
        let mut symbols: Vec<String> = program
            .functions()
            .iter()
            .map(|f| f.symbol.clone())
            .collect();
        symbols.push(MAIN.to_owned());
        let headers: Vec<&str> = clif
            .lines()
            .filter_map(|line| line.strip_prefix("; "))
            .collect();
        assert_eq!(headers, symbols, "{clif}");
        assert_eq!(
            clif.matches("\nfunction ").count() + usize::from(clif.starts_with("function ")),
            symbols.len(),
            "{clif}"
        );
        let object = object::File::parse(&*bytes).unwrap();
        for symbol in &symbols {
            let defined = object
                .symbols()
                .any(|s| s.name() == Ok(symbol.as_str()) && !s.is_undefined());
            assert!(defined, "{symbol} is not defined in the object");
        }
    }

    #[test]
    fn an_object_imports_the_function_by_its_name() {
        let db = TestDb::default();
        let project = app_with_std(&db, LENGTH_STD, "Main(): int => Std.Length(\"ab\");\n");
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let bytes = Cranelift
            .object(&program, &x86_64(), &CHECKED_SETTINGS)
            .unwrap();
        let object = object::File::parse(&*bytes).unwrap();
        let undefined: Vec<&str> = object
            .symbols()
            .filter(|symbol| symbol.is_undefined())
            .filter_map(|symbol| symbol.name().ok())
            .collect();
        assert!(
            undefined.contains(&"mora_rt_string_length"),
            "{undefined:?}"
        );
    }

    /// A standard library with a public `@NoReturn` import of the runtime's
    /// `mora_rt_panic_message`.
    const FAIL_STD: &str = "@NoReturn @Import(Lib = \"mora_rt\", Name = \"mora_rt_panic_message\")\n\
                            public extern Fail(message: string);\n";

    #[test]
    fn a_no_return_import_of_the_runtime_is_given_the_call_site() {
        for test in ["child_fail_debug", "child_fail_release"] {
            let out = child(&format!("cranelift::tests::{test}"));
            assert_eq!(out.status.code(), Some(101), "{test}");
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                "panic at src/Program.mr:2:1: boom\n",
                "{test}"
            );
        }
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_fail_debug() {
        only_in_child(|| {
            let text = "let message = \"boom\";\nFail(message);\n";
            jit_with_std(FAIL_STD, text, CHECKED_SETTINGS)
                .unwrap()
                .run_main();
        });
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_fail_release() {
        only_in_child(|| {
            let text = "let message = \"boom\";\nFail(message);\n";
            jit_with_std(FAIL_STD, text, WRAPPING_SETTINGS)
                .unwrap()
                .run_main();
        });
    }

    #[test]
    fn objects_define_mora_main_and_the_entry_for_every_builtin_target() {
        use object::{Architecture, BinaryFormat};
        let expected = [
            ("x86_64-linux", BinaryFormat::Elf, Architecture::X86_64),
            ("aarch64-linux", BinaryFormat::Elf, Architecture::Aarch64),
            ("aarch64-macos", BinaryFormat::MachO, Architecture::Aarch64),
            ("x86_64-macos", BinaryFormat::MachO, Architecture::X86_64),
            ("x86_64-windows", BinaryFormat::Coff, Architecture::X86_64),
            ("aarch64-windows", BinaryFormat::Coff, Architecture::Aarch64),
            ("riscv64gc-linux", BinaryFormat::Elf, Architecture::Riscv64),
        ];
        assert_eq!(builtin_names().count(), expected.len());
        for (name, format, architecture) in expected {
            let target = Target::builtin(name).unwrap();
            let bytes = object_of("Main(): int { return 7; }\n", &target, CHECKED_SETTINGS);
            // A pair comes back in two words and a triple of `long`s
            // through a pointer, on every target.
            let aggregates = object_of(
                "struct P {\n    public X: long;\n    public Y: int;\n}\n\
                 struct Big {\n    public A: long;\n    public B: long;\n    public C: long;\n}\n\
                 MakeP(a: long): P => new P { X = a, Y = 1 };\n\
                 MakeBig(a: long): Big => new Big { A = a, B = a, C = a };\n\
                 Take(move p: P, move b: Big): long => p.X + b.C;\n\
                 Main(): int { return Take(MakeP(1), MakeBig(2)) == 3 ? 0 : 1; }\n",
                &target,
                CHECKED_SETTINGS,
            );
            // Two overloads, each under a symbol of its own.
            let overloads = object_of(
                "F(x: int): int => 1;\nF(x: uint): int => 2;\n\
                 Main(): int { return F(1) + F(1u); }\n",
                &target,
                CHECKED_SETTINGS,
            );
            let defined = |file: &object::File<'_>, wanted: &str, global: bool| {
                file.symbols().any(|s| {
                    let name = s.name().unwrap();
                    let name = if format == BinaryFormat::MachO {
                        name.strip_prefix('_').unwrap_or(name)
                    } else {
                        name
                    };
                    name == wanted && s.is_definition() && (!global || s.is_global())
                })
            };
            let wide = object::File::parse(&*aggregates).unwrap();
            assert_eq!(wide.architecture(), architecture, "{name}");
            for function in [
                "MakeP(long)",
                "MakeBig(long)",
                "Take(UsersApi.P,UsersApi.Big)",
            ] {
                assert!(
                    defined(&wide, &symbol(function), false),
                    "{name}: no {function}"
                );
            }
            let overloads = object::File::parse(&*overloads).unwrap();
            for function in ["F(int)", "F(uint)"] {
                assert!(
                    defined(&overloads, &symbol(function), false),
                    "{name}: no {function}"
                );
            }
            let file = object::File::parse(&*bytes).unwrap();
            assert_eq!(file.format(), format, "{name}");
            assert_eq!(file.architecture(), architecture, "{name}");
            assert!(defined(&file, MAIN, true), "{name}: no global {MAIN}");
            assert!(defined(&file, &symbol("Main"), false), "{name}: no Main");
            assert!(
                !defined(&file, &symbol("Main"), true),
                "{name}: Main is global"
            );
        }
    }

    #[test]
    fn overloads_run_side_by_side() {
        let text = "struct P {\n    public X: int;\n}\n\
                    F(x: int): int => 1;\nF(x: uint): int => 2;\nF(x: string): int => 3;\n\
                    F(p: P): int => p.X;\nF(t: (int, long)): int => 5;\n\
                    Main(): int { return F(1) * 10000 + F(1u) * 1000 + F(\"s\") * 100 + F(new P { X = 4 }) * 10 + F((1, 2L)); }\n";
        let program = jit(text, CHECKED_SETTINGS);
        assert_eq!(program.run_main(), 12345);
        let int: extern "C" fn(i32) -> i32 = func(&program, "F(int)");
        let uint: extern "C" fn(u32) -> i32 = func(&program, "F(uint)");
        assert_eq!((int(0), uint(0)), (1, 2));
    }

    #[test]
    fn objects_are_position_independent_and_the_jit_is_not() {
        let target = x86_64();
        assert!(
            isa(&target, CHECKED_SETTINGS, true)
                .unwrap()
                .flags()
                .is_pic()
        );
        assert!(
            !isa(&target, CHECKED_SETTINGS, false)
                .unwrap()
                .flags()
                .is_pic()
        );
        assert!(
            isa(&target, CHECKED_SETTINGS, false)
                .unwrap()
                .flags()
                .enable_multi_ret_implicit_sret()
        );
    }

    #[test]
    fn unsupported_targets_are_errors() {
        rejects_changed(
            "x86_64-linux",
            |target| target.object_format = ObjectFormat::Wasm,
            "Cranelift writes no WebAssembly objects",
        );
        rejects_changed(
            "x86_64-linux",
            |target| target.call_conv = CallConv::Aapcs,
            "Cranelift generates no 32-bit Arm code",
        );
        rejects_changed(
            "x86_64-linux",
            |target| target.pointer_width = 32,
            "pointers must be 64 bits wide",
        );
        rejects_changed(
            "x86_64-linux",
            |target| {
                target.triple = "s390x-unknown-linux-gnu".into();
                target.arch = "s390x".into();
                target.endian = Endian::Big;
            },
            "the triple `s390x-unknown-linux-gnu` names the architecture s390x, which the \
             backend does not accept; it accepts x86_64, aarch64, riscv64gc and riscv64a23",
        );
        rejects_changed(
            "x86_64-linux",
            |target| target.triple = "not a triple".into(),
            "`not a triple` is not a target triple: Unrecognized architecture: not a triple",
        );
        rejects_changed(
            "x86_64-linux",
            |target| target.call_conv = CallConv::Win64,
            "the triple implies the system_v convention, not windows_fastcall",
        );
    }

    /// The triples the backend accepts, each with the built-in target whose
    /// description it agrees with.
    const ACCEPTED: [(&str, &str); 29] = [
        ("x86_64-linux", "x86_64-unknown-linux-musl"),
        ("x86_64-linux", "x86_64-unknown-linux-gnu"),
        ("x86_64-linux", "x86_64-pc-linux-gnu"),
        ("aarch64-linux", "aarch64-unknown-linux-musl"),
        ("aarch64-linux", "aarch64-unknown-linux-gnu"),
        ("riscv64gc-linux", "riscv64gc-unknown-linux-musl"),
        ("riscv64gc-linux", "riscv64gc-unknown-linux-gnu"),
        ("riscv64gc-linux", "riscv64a23-unknown-linux-musl"),
        ("riscv64gc-linux", "riscv64a23-unknown-linux-gnu"),
        ("x86_64-macos", "x86_64-apple-darwin"),
        ("x86_64-macos", "x86_64-apple-macosx"),
        ("x86_64-macos", "x86_64-apple-macosx10.12.0"),
        ("aarch64-macos", "aarch64-apple-darwin"),
        ("aarch64-macos", "aarch64-unknown-darwin"),
        ("aarch64-macos", "aarch64-apple-macosx"),
        ("aarch64-macos", "aarch64-apple-macosx14.0"),
        // target-lexicon reads `arm64` as aarch64 and `unknown` as no
        // environment.
        ("aarch64-macos", "arm64-apple-darwin"),
        ("aarch64-macos", "aarch64-apple-macosx-unknown"),
        ("x86_64-windows", "x86_64-pc-windows-gnullvm"),
        ("x86_64-windows", "x86_64-pc-windows-gnu"),
        ("x86_64-windows", "x86_64-pc-windows-msvc"),
        ("x86_64-windows", "x86_64-unknown-windows-gnullvm"),
        ("aarch64-windows", "aarch64-pc-windows-gnullvm"),
        ("aarch64-windows", "aarch64-pc-windows-gnu"),
        ("aarch64-windows", "aarch64-pc-windows-msvc"),
        ("aarch64-linux", "arm64-unknown-linux-gnu"),
        ("x86_64-linux", "x86_64-unknown-linux-musl-elf"),
        ("aarch64-macos", "aarch64-apple-darwin-macho"),
        ("x86_64-windows", "x86_64-pc-windows-msvc-coff"),
    ];

    #[test]
    fn every_accepted_triple_builds_an_object_for_its_description() {
        use object::{Architecture, BinaryFormat};
        for (name, triple) in ACCEPTED {
            let mut target = Target::builtin(name).unwrap();
            target.triple = triple.into();
            let bytes = object_of(HEAP_LITERAL, &target, CHECKED_SETTINGS);
            let file = object::File::parse(&*bytes).unwrap();
            let format = match target.object_format {
                ObjectFormat::Elf => BinaryFormat::Elf,
                ObjectFormat::Macho => BinaryFormat::MachO,
                _ => BinaryFormat::Coff,
            };
            let architecture = match target.arch.as_str() {
                "x86_64" => Architecture::X86_64,
                "aarch64" => Architecture::Aarch64,
                _ => Architecture::Riscv64,
            };
            assert_eq!(file.format(), format, "{triple}");
            assert_eq!(file.architecture(), architecture, "{triple}");
        }
    }

    #[test]
    fn the_vendor_and_the_accepted_environments_change_no_byte_of_the_object() {
        // A `macosx` triple with a version writes it as the object's minimum
        // macOS version, so only the ones without a version are the same.
        for (name, triple) in ACCEPTED {
            let os = Triple::from_str(triple).unwrap().operating_system;
            if matches!(os, OperatingSystem::MacOSX(Some(_))) {
                continue;
            }
            let builtin = Target::builtin(name).unwrap();
            let mut changed = builtin.clone();
            changed.triple = triple.into();
            assert_eq!(
                object_of(HEAP_LITERAL, &changed, CHECKED_SETTINGS),
                object_of(HEAP_LITERAL, &builtin, CHECKED_SETTINGS),
                "{triple}"
            );
        }
    }

    #[test]
    fn a_macosx_triple_gives_its_version_as_the_minimum_macos() {
        use object::read::macho::MachOFile64;
        let minos = |triple: &str| {
            let mut target = Target::builtin("aarch64-macos").unwrap();
            target.triple = triple.into();
            let bytes = object_of(HEAP_LITERAL, &target, CHECKED_SETTINGS);
            let file = MachOFile64::<object::Endianness>::parse(&*bytes).unwrap();
            let (command, _) = file.build_version().unwrap().unwrap();
            command.minos.get(object::Endianness::Little)
        };
        assert_eq!(
            minos("aarch64-apple-macosx14.2"),
            object::macho::Version::new(14, 2, 0)
        );
        assert_eq!(
            minos("aarch64-apple-darwin"),
            object::macho::Version::new(0, 0, 0)
        );
    }

    /// Asserts that each of `cases`, a built-in target and a triple, is
    /// rejected for `reason(triple)`.
    fn rejects_triples(cases: &[(&str, &str)], reason: impl Fn(&str) -> String) {
        for &(name, triple) in cases {
            rejects_changed(
                name,
                |target| target.triple = triple.into(),
                &reason(triple),
            );
        }
    }

    #[test]
    fn a_triple_of_another_architecture_is_rejected() {
        rejects_triples(
            &[
                ("aarch64-linux", "aarch64_be-unknown-linux-gnu"),
                ("riscv64gc-linux", "riscv64imac-unknown-linux-musl"),
                ("riscv64gc-linux", "riscv64-unknown-linux-musl"),
                ("x86_64-linux", "unknown-unknown-linux-musl"),
                ("x86_64-linux", "i686-unknown-linux-gnu"),
                ("x86_64-linux", "s390x-unknown-linux-gnu"),
            ],
            |triple| {
                let architecture = triple.split('-').next().unwrap();
                format!(
                    "the triple `{triple}` names the architecture {architecture}, which the \
                     backend does not accept; it accepts x86_64, aarch64, riscv64gc and riscv64a23"
                )
            },
        );
        // The big-endian one with a description that says so is rejected
        // all the same, before Cranelift asserts that aarch64 is little-endian.
        rejects_changed(
            "aarch64-linux",
            |target| {
                target.triple = "aarch64_be-unknown-linux-gnu".into();
                target.arch = "aarch64_be".into();
                target.endian = Endian::Big;
            },
            "the triple `aarch64_be-unknown-linux-gnu` names the architecture aarch64_be, which \
             the backend does not accept; it accepts x86_64, aarch64, riscv64gc and riscv64a23",
        );
    }

    #[test]
    fn a_triple_of_another_instruction_set_than_arch_is_rejected() {
        rejects_changed(
            "x86_64-linux",
            |target| target.triple = "aarch64-unknown-linux-musl".into(),
            "the triple `aarch64-unknown-linux-musl` names the instruction set aarch64, \
             but `arch` is x86_64",
        );
        rejects_changed(
            "riscv64gc-linux",
            |target| target.arch = "riscv64gc".into(),
            "the triple `riscv64gc-unknown-linux-musl` names the instruction set riscv64, \
             but `arch` is riscv64gc",
        );
        rejects_changed(
            "x86_64-linux",
            |target| target.endian = Endian::Big,
            "the triple `x86_64-unknown-linux-musl` is little-endian, but `endian` is big",
        );
    }

    #[test]
    fn a_triple_of_another_operating_system_is_rejected() {
        rejects_triples(
            &[
                ("x86_64-linux", "x86_64-unknown-freebsd"),
                ("x86_64-linux", "x86_64-unknown-uefi"),
                ("aarch64-linux", "aarch64-unknown-none-softfloat-elf"),
                ("x86_64-windows", "x86_64-pc-cygwin-coff"),
                ("aarch64-macos", "aarch64-apple-ios"),
                ("aarch64-macos", "aarch64-apple-ios17.0"),
                ("aarch64-macos", "aarch64-apple-ios-sim"),
                ("aarch64-macos", "aarch64-apple-ios-macabi"),
                ("aarch64-macos", "aarch64-apple-tvos"),
                ("aarch64-macos", "aarch64-apple-watchos"),
                ("aarch64-macos", "aarch64-apple-visionos"),
                ("aarch64-macos", "aarch64-apple-xros1.0"),
                // Darwin's version is the kernel's, which Cranelift would
                // write as the minimum macOS version.
                ("aarch64-macos", "aarch64-apple-darwin23.1"),
                ("x86_64-macos", "x86_64-apple-darwin19"),
            ],
            |triple| {
                let os = Triple::from_str(triple).unwrap().operating_system;
                format!(
                    "the triple `{triple}` names the operating system {os}, which the backend \
                     does not accept; it accepts linux, darwin without a version, macosx with or \
                     without one, and windows"
                )
            },
        );
        // Cranelift writes riscv64 code only in ELF objects.
        rejects_triples(
            &[
                ("riscv64gc-linux", "riscv64gc-apple-darwin"),
                ("riscv64gc-linux", "riscv64gc-pc-windows-msvc"),
                ("riscv64gc-linux", "riscv64a23-apple-macosx"),
                ("riscv64gc-linux", "riscv64a23-pc-windows-gnu"),
            ],
            |triple| {
                let os = Triple::from_str(triple).unwrap().operating_system;
                format!(
                    "the triple `{triple}` names the operating system {os}, which the backend \
                     does not accept; it accepts only linux for riscv64"
                )
            },
        );
    }

    #[test]
    fn a_triple_of_another_os_than_the_description_is_rejected() {
        let cases = [
            ("x86_64-linux", "x86_64-apple-darwin", "macos", "linux"),
            (
                "x86_64-linux",
                "x86_64-pc-windows-gnullvm",
                "windows",
                "linux",
            ),
            (
                "x86_64-macos",
                "x86_64-unknown-linux-musl",
                "linux",
                "macos",
            ),
            (
                "aarch64-windows",
                "aarch64-apple-macosx14.0",
                "macos",
                "windows",
            ),
        ];
        for (name, triple, os, expected) in cases {
            rejects_changed(
                name,
                |target| target.triple = triple.into(),
                &format!("the triple `{triple}` is for {os}, but `os` is {expected}"),
            );
        }
    }

    #[test]
    fn a_triple_of_another_environment_is_rejected() {
        let cases = [
            (
                "aarch64-linux",
                "aarch64-unknown-linux-gnu_ilp32",
                "the environment gnu_ilp32",
            ),
            (
                "x86_64-linux",
                "x86_64-unknown-linux-gnux32",
                "the environment gnux32",
            ),
            (
                "aarch64-linux",
                "aarch64-unknown-linux-softfloat",
                "the environment softfloat",
            ),
            (
                "riscv64gc-linux",
                "riscv64gc-unknown-linux-softfloat",
                "the environment softfloat",
            ),
            (
                "x86_64-linux",
                "x86_64-unknown-linux-softfloat",
                "the environment softfloat",
            ),
            (
                "x86_64-linux",
                "x86_64-unknown-linux-android",
                "the environment android",
            ),
            ("x86_64-linux", "x86_64-unknown-linux", "no environment"),
        ];
        for (name, triple, environment) in cases {
            rejects_changed(
                name,
                |target| target.triple = triple.into(),
                &format!(
                    "the triple `{triple}` names {environment}, which the backend does not \
                     accept; it accepts gnu and musl on linux"
                ),
            );
        }
        let cases = [
            ("x86_64-windows", "x86_64-pc-windows", "no environment"),
            (
                "aarch64-windows",
                "aarch64-pc-windows-softfloat",
                "the environment softfloat",
            ),
        ];
        for (name, triple, environment) in cases {
            rejects_changed(
                name,
                |target| target.triple = triple.into(),
                &format!(
                    "the triple `{triple}` names {environment}, which the backend does not \
                     accept; it accepts msvc, gnu and gnullvm on windows"
                ),
            );
        }
        let cases = [
            (
                "aarch64-macos",
                "aarch64-apple-macosx-sim",
                "the environment sim",
            ),
            (
                "aarch64-macos",
                "aarch64-apple-macosx14.0-macabi",
                "the environment macabi",
            ),
            (
                "aarch64-macos",
                "aarch64-apple-darwin-gnu",
                "the environment gnu",
            ),
        ];
        for (name, triple, environment) in cases {
            rejects_changed(
                name,
                |target| target.triple = triple.into(),
                &format!(
                    "the triple `{triple}` names {environment}, which the backend does not \
                     accept; it accepts no environment on macos"
                ),
            );
        }
    }

    #[test]
    fn a_triple_of_another_object_format_is_rejected() {
        let cases = [
            (
                "aarch64-linux",
                "aarch64-unknown-linux-musl-coff",
                "coff",
                "elf on linux",
            ),
            (
                "x86_64-linux",
                "x86_64-unknown-linux-musl-xcoff",
                "xcoff",
                "elf on linux",
            ),
            (
                "x86_64-linux",
                "x86_64-unknown-linux-musl-unknown",
                "unknown",
                "elf on linux",
            ),
            (
                "x86_64-linux",
                "x86_64-unknown-linux-musl-macho",
                "macho",
                "elf on linux",
            ),
            (
                "x86_64-macos",
                "x86_64-apple-darwin-elf",
                "elf",
                "macho on macos",
            ),
            (
                "x86_64-windows",
                "x86_64-pc-windows-gnullvm-elf",
                "elf",
                "coff on windows",
            ),
        ];
        for (name, triple, format, accepted) in cases {
            rejects_changed(
                name,
                |target| target.triple = triple.into(),
                &format!(
                    "the triple `{triple}` gives {format} objects, which the backend does not \
                     accept; it accepts {accepted}"
                ),
            );
        }
        // A description of riscv64 in another format than ELF, which
        // Cranelift does not write riscv64 code in.
        let cases = [
            (
                "riscv64gc-unknown-linux-musl-coff",
                ObjectFormat::Coff,
                LinkerFlavor::LldLink,
            ),
            (
                "riscv64gc-unknown-linux-musl-macho",
                ObjectFormat::Macho,
                LinkerFlavor::Ld64,
            ),
        ];
        for (triple, format, linker) in cases {
            rejects_changed(
                "riscv64gc-linux",
                |target| {
                    target.triple = triple.into();
                    target.object_format = format;
                    target.linker.flavor = linker;
                },
                &format!(
                    "the triple `{triple}` gives {} objects, which the backend does not \
                     accept; it accepts elf on linux",
                    format.name()
                ),
            );
        }
    }

    #[test]
    fn a_triple_of_another_object_format_than_the_description_is_rejected() {
        let cases = [
            (
                "x86_64-linux",
                ObjectFormat::Coff,
                LinkerFlavor::LldLink,
                "elf",
                "coff",
            ),
            (
                "x86_64-windows",
                ObjectFormat::Elf,
                LinkerFlavor::LdLld,
                "coff",
                "elf",
            ),
            (
                "aarch64-macos",
                ObjectFormat::Elf,
                LinkerFlavor::LdLld,
                "macho",
                "elf",
            ),
        ];
        for (name, format, linker, given, expected) in cases {
            let triple = Target::builtin(name).unwrap().triple;
            rejects_changed(
                name,
                |target| {
                    target.object_format = format;
                    target.linker.flavor = linker;
                },
                &format!(
                    "the triple `{triple}` gives {given} objects, but `object-format` is \
                     {expected}"
                ),
            );
        }
    }

    #[test]
    fn an_unknown_host_is_unsupported() {
        let unknown = || mora_target::Error::Unknown("pdp11-unix".into());
        assert_eq!(
            unsupported_host(unknown()),
            CodegenError::UnsupportedTarget {
                target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
                reason: unknown().to_string(),
            }
        );
    }

    #[test]
    fn cranelift_errors_keep_the_message() {
        assert_eq!(
            cranelift_error("boom"),
            CodegenError::Cranelift("boom".into())
        );
    }

    #[test]
    fn profiles_choose_the_optimization_level() {
        assert_eq!(opt_level(CHECKED_SETTINGS), "none");
        assert_eq!(opt_level(WRAPPING_SETTINGS), "speed");
        let target = x86_64();
        let debug = isa(&target, CHECKED_SETTINGS, false).unwrap();
        assert_eq!(debug.flags().opt_level(), OptLevel::None);
        let release = isa(&target, WRAPPING_SETTINGS, false).unwrap();
        assert_eq!(release.flags().opt_level(), OptLevel::Speed);
    }

    #[test]
    fn calling_conventions_follow_the_target() {
        let expected = [
            ("x86_64-linux", IsaCallConv::SystemV),
            ("aarch64-linux", IsaCallConv::SystemV),
            ("aarch64-macos", IsaCallConv::AppleAarch64),
            ("x86_64-macos", IsaCallConv::SystemV),
            ("x86_64-windows", IsaCallConv::WindowsFastcall),
            ("aarch64-windows", IsaCallConv::WindowsFastcall),
            ("riscv64gc-linux", IsaCallConv::SystemV),
        ];
        assert_eq!(builtin_names().count(), expected.len());
        for (name, conv) in expected {
            let target = Target::builtin(name).unwrap();
            assert_eq!(call_conv(&target).unwrap(), conv, "{name}");
            assert_eq!(
                isa(&target, CHECKED_SETTINGS, true)
                    .unwrap()
                    .default_call_conv(),
                conv,
                "{name}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "internal error generating code for UsersApi.Main: \
                               invalid MIR: an entry point that returns a type other than \
                               `()`, `int` or a `Result`")]
    fn an_entry_returning_another_type_is_an_internal_error() {
        // The front end reports it (`MR0120`); code generation still checks.
        let db = TestDb::default();
        let project =
            mora_hir::test_support::app(&db, &[("src/Program.mr", "Main(): long { return 7; }\n")]);
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let _ = Cranelift.jit(&program, &CHECKED_SETTINGS);
    }

    /// The panic message of compiling an entry point whose result is
    /// `ty`. Lowering stops earlier on such a result, so the body of
    /// `Main() {}` is given it here.
    fn panic_of_an_entry_returning(ty: Ty) -> String {
        let db = TestDb::default();
        let project = app_of(&db, "Main() {}\n");
        let file = mora_hir::test_support::file_named(&db, project, "src/Program.mr");
        let item = mora_hir::test_support::item_named(&db, project, file, "Main");
        let mir = mora_mir::mir(&db, project, file, mora_hir::BodyOwner::Item(item.item));
        let mut body = mir.bodies[0].clone();
        body.locals[LocalId::RETURN.index()].ty = LocalTy::Value(ty);
        let program = Program::from_body(&db, project, file, &body);
        let payload = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let _ = Cranelift.jit(&program, &CHECKED_SETTINGS);
        }))
        .expect_err("the entry point compiled");
        payload.downcast::<String>().map(|text| *text).unwrap()
    }

    #[test]
    fn an_entry_returning_a_result_waits_for_results() {
        // A `Result` is a type of the standard library, with its two type
        // arguments or, written without them, none.
        let int = Ty::Primitive(Primitive::Int);
        for ty in [
            mora_hir::test_support::result_of(Ty::UNIT, Ty::String),
            mora_hir::test_support::result_of(int, Ty::String),
            unsupported_of(
                Construct::External(library_row_id("Std.Result")),
                Vec::new(),
            ),
        ] {
            assert_eq!(
                panic_of_an_entry_returning(ty),
                "internal error generating code for UsersApi.Main: an entry point that \
                 returns a `Result` is not lowered until M3.7"
            );
        }
    }

    #[test]
    fn an_entry_returning_another_unsupported_type_is_broken_mir() {
        // The front end reports these (`MR0120`). An external type with two
        // arguments is a `Result` only when the first is `()` or `int`; its
        // name is not kept, so another such type looks the same.
        let int = || Ty::Primitive(Primitive::Int);
        let result_of = mora_hir::test_support::result_of;
        for ty in [
            result_of(Ty::String, Ty::String),
            result_of(Ty::Primitive(Primitive::Bool), int()),
            result_of(result_of(int(), Ty::String), Ty::String),
            unsupported_of(Construct::External(library_row_id("Std.List")), vec![int()]),
            unsupported_of(
                Construct::External(library_row_id("Std.Func")),
                vec![int(), int(), int()],
            ),
            unsupported_of(Construct::Optional, vec![int()]),
            unsupported_of(Construct::Function, vec![int()]),
            unsupported_of(Construct::Class, Vec::new()),
            unsupported_of(Construct::Generic, vec![int(), Ty::String]),
        ] {
            assert_eq!(
                panic_of_an_entry_returning(ty.clone()),
                "internal error generating code for UsersApi.Main: invalid MIR: an entry \
                 point that returns a type other than `()`, `int` or a `Result`",
                "{ty:?}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "an entry point with parameters is not lowered until M2.3")]
    fn an_entry_with_parameters_is_an_internal_error() {
        let db = TestDb::default();
        let project = app_of(&db, "F(a: int): int => 1;\n");
        let file = mora_hir::test_support::file_named(&db, project, "src/Program.mr");
        let item = mora_hir::test_support::item_named(&db, project, file, "F");
        let mir = mora_mir::mir(&db, project, file, mora_hir::BodyOwner::Item(item.item));
        let program = Program::from_body(&db, project, file, &mir.bodies[0]);
        let _ = Cranelift.jit(&program, &CHECKED_SETTINGS);
    }

    #[test]
    #[should_panic(expected = "an entry point with parameters is not lowered until M2.3")]
    fn an_entry_with_parameters_and_no_result_is_an_internal_error() {
        let db = TestDb::default();
        let project = app_of(&db, "F(a: int) {}\n");
        let file = mora_hir::test_support::file_named(&db, project, "src/Program.mr");
        let item = mora_hir::test_support::item_named(&db, project, file, "F");
        let mir = mora_mir::mir(&db, project, file, mora_hir::BodyOwner::Item(item.item));
        let program = Program::from_body(&db, project, file, &mir.bodies[0]);
        let _ = Cranelift.jit(&program, &CHECKED_SETTINGS);
    }

    #[test]
    fn every_target_probes_the_stack_inline() {
        for name in builtin_names() {
            let target = Target::builtin(name).unwrap();
            for profile in [CHECKED_SETTINGS, WRAPPING_SETTINGS] {
                let isa = isa(&target, profile, true).unwrap();
                assert!(isa.flags().enable_probestack(), "{name}");
                assert_eq!(
                    isa.flags().probestack_strategy(),
                    ProbestackStrategy::Inline,
                    "{name}"
                );
            }
        }
    }

    /// `F`, whose locals take 128 KiB, built up from a `long` of 7 that it
    /// returns, and a call of it.
    fn large_frame() -> String {
        // Writing to a `String` cannot fail.
        let mut text = doubling(13);
        text.push_str("F(): long {\n    let s0 = new S0 { A = 7 };\n");
        for i in 1..=13 {
            let before = i - 1;
            let _ = writeln!(
                text,
                "    let s{i} = new S{i} {{ A = s{before}, B = s{before} }};"
            );
        }
        let _ = write!(
            text,
            "    return s13{};\n}}\nF();\n",
            ".B".repeat(13) + ".A"
        );
        text
    }

    #[test]
    fn a_large_frame_runs_with_its_pages_probed() {
        let text = large_frame();
        for profile in [CHECKED_SETTINGS, WRAPPING_SETTINGS] {
            let program = jit(&text, profile);
            assert_eq!(func::<extern "C" fn() -> i64>(&program, "F")(), 7);
        }
    }

    /// The code of the function `F()` in the object of `text` built for
    /// `target`.
    fn code_of_f(text: &str, target: &Target) -> Vec<u8> {
        let bytes = object_of(text, target, WRAPPING_SETTINGS);
        let file = object::File::parse(&*bytes).unwrap();
        let f = file
            .symbols()
            .find(|s| s.name() == Ok(symbol("F()").as_str()))
            .unwrap();
        let section = file.section_by_index(f.section_index().unwrap()).unwrap();
        let start = usize::try_from(f.address() - section.address()).unwrap();
        let end = start + usize::try_from(f.size()).unwrap();
        section.data().unwrap()[start..end].to_vec()
    }

    /// The little-endian 32-bit immediate at `at` in `code`.
    fn imm32(code: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(code[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn x86_64_probes_each_page_of_a_large_frame_first() {
        // After saving the frame pointer, and before any other access to
        // the stack, `F` steps the stack pointer down a 4 KiB page at a
        // time, from the top, and stores to each page; then it puts the
        // stack pointer back and allocates the frame the pages cover:
        //
        //       push rbp ; mov rbp, rsp
        //       mov r11, rsp ; sub r11, PROBED
        //   L:  sub rsp, 0x1000 ; mov dword [rsp], 0
        //       cmp r11, rsp ; jne L
        //       add rsp, PROBED ; sub rsp, FRAME
        // A local of `S19`, 4 MiB.
        let code = code_of_f(&frame_of([19]), &x86_64());
        assert_eq!(
            code[..4],
            [0x55, 0x48, 0x89, 0xE5],
            "push rbp; mov rbp, rsp"
        );
        assert_eq!(
            code[4..10],
            [0x49, 0x89, 0xE3, 0x49, 0x81, 0xEB],
            "mov r11, rsp; sub r11"
        );
        let probed = imm32(&code, 10);
        const LOOP: [u8; 23] = [
            0x48, 0x81, 0xEC, 0x00, 0x10, 0x00, 0x00, // sub rsp, 0x1000
            0xC7, 0x04, 0x24, 0x00, 0x00, 0x00, 0x00, // mov dword [rsp], 0
            0x4C, 0x3B, 0xDC, // cmp r11, rsp
            0x0F, 0x85, 0xE9, 0xFF, 0xFF, 0xFF, // jne back to the `sub`
        ];
        assert_eq!(code[14..37], LOOP);
        assert_eq!(code[37..40], [0x48, 0x81, 0xC4], "add rsp");
        assert_eq!(imm32(&code, 40), probed);
        assert_eq!(code[44..47], [0x48, 0x81, 0xEC], "sub rsp");
        let frame = imm32(&code, 47);
        // Whole pages, every one the frame reaches into and no more.
        assert_eq!(probed % 4096, 0);
        assert!(
            frame >= 4 << 20 && frame <= probed && probed - frame < 4096,
            "{frame} {probed}"
        );
    }

    #[test]
    fn aarch64_probes_each_page_of_a_large_frame_first() {
        // After saving the frame pointer and link register, and before any
        // other access to the stack, `F` stores to each 4 KiB page below the
        // stack pointer, from the top down, until it passes the frame:
        //
        //       stp x29, x30, [sp, #-16]! ; mov x29, sp
        //       mov x16, #0 ; mov x17, #END (one or more instructions)
        //   L:  sub x16, x16, #1, lsl #12 ; str wzr, [sp, x16]
        //       cmn x16, x17 ; b.gt L
        let code = code_of_f(&frame_of([19]), &Target::builtin("aarch64-linux").unwrap());
        let words: Vec<u32> = code
            .chunks(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect();
        assert_eq!(words[..3], [0xA9BF_7BFD, 0x9100_03FD, 0xD280_0010]);
        // A `movz` and `movk`s into w17 or x17 build the end.
        let mut end = 0u64;
        let mut at = 3;
        while let Some(&word) = words.get(at)
            && word & 0x1F == 17
            && matches!(word & 0x7F80_0000, 0x5280_0000 | 0x7280_0000)
        {
            end |= u64::from((word >> 5) & 0xFFFF) << (16 * ((word >> 21) & 3));
            at += 1;
        }
        assert_eq!(
            words[at..at + 4],
            [0xD140_0610, 0xB830_6BFF, 0xAB11_021F, 0x54FF_FFAC],
            "sub x16, x16, #1, lsl #12; str wzr, [sp, x16]; cmn x16, x17; b.gt"
        );
        assert!(end >= 4 << 20, "{end}");
    }

    #[test]
    fn riscv64_probes_a_large_frame_from_the_bottom_up() {
        // This pins the order Cranelift 0.138 uses on riscv64, which §13.10
        // states as an exception: its loop stores first to the bottom of the
        // probed area, `sp - STEP`, and moves up a page at a time, stopping
        // before the page just below `sp`. A frame that runs past the free
        // stack is touched first far below the guard page. Reported as
        // https://github.com/bytecodealliance/wasmtime/issues/15447. When a
        // Cranelift update probes from the top down, as on x86-64 and
        // aarch64, this test fails; then the exception leaves §13.10 and
        // this test checks the new order.
        //
        //       addi sp, sp, -16 ; sd ra, 8(sp) ; sd s0, 0(sp) ; mv s0, sp
        //       lui t6, STEP ; lui t3, 0x1
        //   L:  bgeu t3, t6, done ; sub t5, sp, t6 ; sb zero, 0(t5)
        //       sub t6, t6, t3 ; j L
        let code = code_of_f(
            &frame_of([19]),
            &Target::builtin("riscv64gc-linux").unwrap(),
        );
        let words: Vec<u32> = code
            .chunks(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect();
        assert_eq!(
            words[..4],
            [0xFF01_0113, 0x0011_3423, 0x0081_3023, 0x0001_0413]
        );
        // `lui t6, STEP`: the step starts at the bottom, the whole frame.
        assert_eq!(words[4] & 0xFFF, 0xFB7, "lui t6");
        let step = words[4] & 0xFFFF_F000;
        assert_eq!(step, 4 << 20);
        assert_eq!(words[5], 0x0000_1E37, "lui t3, 0x1");
        assert_eq!(
            words[6..11],
            [
                0x01FE_7A63,
                0x41F1_0F33,
                0x000F_0023,
                0x41CF_8FB3,
                0xFF1F_F06F
            ],
            "bgeu t3, t6, done; sub t5, sp, t6; sb zero, 0(t5); sub t6, t6, t3; j L"
        );
    }

    /// The structs of [`doubling`] up to `S28`, a function `F` with a local
    /// of each struct `S{i}` for `i` in `sizes`, and a call of it.
    fn frame_of(sizes: impl IntoIterator<Item = u32>) -> String {
        // Writing to a `String` cannot fail.
        let mut text = doubling(28);
        text.push_str("F(): int {\n");
        for i in sizes {
            let _ = writeln!(text, "    var a{i}: S{i};");
        }
        text.push_str("    return 1;\n}\nF();\n");
        text
    }

    /// What building the app of `text` for x86_64 gives.
    fn build(text: &str) -> Result<Vec<u8>, CodegenError> {
        build_object(text, &x86_64(), CHECKED_SETTINGS)
    }

    #[test]
    fn a_frame_at_the_limit_builds() {
        // `S13` to `S26` take 2^30 - 2^16 bytes. Running it would need a
        // 1 GiB stack, so it is only built.
        let size: u64 = (13..=26).map(|i| 8u64 << i).sum();
        assert_eq!(size, crate::size::MAX_FRAME_SLOTS);
        assert!(build(&frame_of(13..=26)).is_ok());
    }

    #[test]
    fn a_frame_past_the_limit_is_reported_at_its_function() {
        let text = frame_of((13..=26).chain([0]));
        let Err(CodegenError::FrameTooLarge { name, span }) = build(&text) else {
            panic!("built");
        };
        assert_eq!(name, "UsersApi.F");
        assert_eq!(&text[std::ops::Range::<usize>::from(span.range)], "F");
        let diagnostic = CodegenError::FrameTooLarge { name, span }
            .diagnostic()
            .unwrap();
        assert_eq!(diagnostic.code.to_string(), "MR0156");
        assert_eq!(
            diagnostic.primary.message.as_deref(),
            Some("its stack frame is too large")
        );
    }

    #[test]
    #[ignore = "compiling a call with 9,000 arguments takes minutes; the nightly workflow runs it"]
    fn a_frame_too_large_for_the_code_generator_is_reported_at_its_function() {
        // The call to `G` keeps each of its 9,000 arguments in a stack slot
        // of 8 bytes, and passes each on the stack too. The locals and the
        // slots of the arguments take 2^30 - 71,360 bytes, within the limit
        // of the slots; the 72,000 bytes of arguments passed on the stack
        // take the frame past 2^30.
        let locals = [9, 11, 12, 13].into_iter().chain(15..=26);
        let size: u64 = locals.clone().map(|i| 8u64 << i).sum::<u64>() + 9000 * 8;
        assert_eq!(size, (1 << 30) - 71_360);
        assert!(size <= crate::size::MAX_FRAME_SLOTS);
        let arguments: Vec<String> = (0..9000).map(|i| i.to_string()).collect();
        let parameters: Vec<String> = (0..9000).map(|i| format!("p{i}: int")).collect();
        let mut text = frame_of(locals).replace(
            "    return 1;\n",
            &format!("    return G({});\n", arguments.join(", ")),
        );
        // Writing to a `String` cannot fail.
        let _ = writeln!(text, "G({}): int => 1;", parameters.join(", "));
        let error = build(&text).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the stack frame of `UsersApi.F` would take more than 2^30 bytes"
        );
        let CodegenError::FrameTooLarge { span, .. } = error else {
            panic!("{error}");
        };
        assert_eq!(&text[std::ops::Range::<usize>::from(span.range)], "F");
    }

    #[test]
    fn large_locals_of_the_top_level_statements_are_reported() {
        for locals in [
            "var t: S28;\n",
            "var t: S27;\n",
            "var a: S26;\nvar b: S26;\nvar c: S26;\n",
        ] {
            let text = format!("{}{locals}", doubling(28));
            assert!(
                matches!(build(&text), Err(CodegenError::FrameTooLarge { .. })),
                "{locals:?}"
            );
        }
    }

    #[test]
    fn a_large_parameter_has_no_slot() {
        let program = function::tests::jit_one_in(
            &format!("{}F(a: S28): int => 1;\n", doubling(28)),
            "F",
            CHECKED_SETTINGS,
        );
        let _ = func::<extern "C" fn(*const u8) -> i32>(&program, "F");
    }
}
