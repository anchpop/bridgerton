//! The Kotlin language: a class per object, functions, and value types over `runtime.kt`.
//!
//! Every type is spelled with its full package, because a Rust name may equal a Kotlin one
//! (an enum case `List`, a type `Error`), and the nearest declaration would win. In an
//! expression a parameter or getter would win even over a package's first segment, so what
//! function bodies construct has an imported alias instead.
use crate::{
    Error,
    exports::{Definition, Function, Object, Role, Stable},
    schema::{Failure, Field, Parameter, Shape, Type},
};

const RUNTIME: &str = include_str!("runtime.kt");
const FINGERPRINT: &str = "@bridge_interface_bytes@";
const LIBRARY: &str = "@library@";
/// The generated API's package. The host's choices aren't part of the interface, so the
/// fingerprint covers these placeholders instead.
const PACKAGE: &str = "@package@";

pub(crate) fn fingerprint(definition: &Definition) -> [u8; 32] {
    crate::native::fingerprint(&[RUNTIME, &definition.kotlin()])
}

/// Write `Bridge.kt`, in `package`, and the runtime under it, which loads `library`.
pub fn generate(output: &std::path::Path, package: &str, library: &str) -> std::io::Result<()> {
    let definition = crate::exports::definition().map_err(std::io::Error::other)?;
    let bytes = fingerprint(&definition)
        .map(|byte| (byte as i8).to_string())
        .join(", ");
    let runtime = RUNTIME
        .replace(FINGERPRINT, &bytes)
        .replace(PACKAGE, package)
        .replace(LIBRARY, library);
    std::fs::create_dir_all(output)?;
    std::fs::write(output.join("BridgeRuntime.kt"), runtime)?;
    std::fs::write(
        output.join("Bridge.kt"),
        definition
            .kotlin()
            .replace(FINGERPRINT, &bytes)
            .replace(PACKAGE, package),
    )
}

/// Any Rust name is a Kotlin one between backticks, keywords included.
fn label(name: &str) -> String {
    format!("`{}`", name.trim_start_matches("r#"))
}
fn declared(name: &str) -> String {
    format!("{PACKAGE}.{}", label(name))
}
/// The alias under which function bodies construct the class `name`. Without backticks, which
/// Kotlin 2.5 doesn't resolve in an alias.
fn alias(name: &str) -> String {
    format!("bridgeNew_{}", name.trim_start_matches("r#"))
}
const BYTES: Type = Type::Scalar("UInt8");

/// The Kotlin type of a scalar, and what its codec is called in `runtime.kt`. Names differ
/// from Rust's only in signedness: each type is the smallest signed one that is convenient.
fn scalar(name: &str) -> (&'static str, &'static str) {
    match name {
        "Bool" => ("kotlin.Boolean", "boolean"),
        "Int8" => ("kotlin.Int", "i8"),
        "UInt8" => ("kotlin.Int", "u8"),
        "Int16" => ("kotlin.Int", "i16"),
        "UInt16" => ("kotlin.Int", "u16"),
        "Int32" => ("kotlin.Int", "i32"),
        "UInt32" => ("kotlin.Long", "u32"),
        "Int64" => ("kotlin.Long", "i64"),
        "UInt64" => ("kotlin.Long", "u64"),
        "Float" => ("kotlin.Float", "f32"),
        "Double" => ("kotlin.Double", "f64"),
        "String" => ("kotlin.String", "string"),
        "BridgeTimestamp" => ("kotlin.time.Instant", "instant"),
        other => panic!("no Kotlin type for the scalar {other}"),
    }
}

impl Type {
    pub fn kotlin(&self) -> String {
        match self {
            Self::Scalar("BridgeUnit") => "kotlin.Unit".into(),
            Self::Scalar(name) => scalar(name).0.into(),
            Self::Named(name) | Self::Object(name) => declared(name),
            Self::Optional(ty) => {
                assert!(
                    !matches!(**ty, Self::Optional(_)),
                    "Kotlin cannot tell Some(None) from None; use an enum"
                );
                format!("{}?", ty.kotlin())
            }
            Self::Array(ty) if **ty == BYTES => "kotlin.ByteArray".into(),
            Self::Array(ty) => format!("kotlin.collections.List<{}>", ty.kotlin()),
            Self::Set(ty) => format!("kotlin.collections.Set<{}>", ty.kotlin()),
            Self::Map(k, v) => {
                format!("kotlin.collections.Map<{}, {}>", k.kotlin(), v.kotlin())
            }
            Self::Pair(a, b) => format!("kotlin.Pair<{}, {}>", a.kotlin(), b.kotlin()),
            Self::Triple(a, b, c) => {
                format!(
                    "kotlin.Triple<{}, {}, {}>",
                    a.kotlin(),
                    b.kotlin(),
                    c.kotlin()
                )
            }
        }
    }
    /// Decode one value from the reader `__r`.
    fn read(&self) -> String {
        match self {
            Self::Scalar("BridgeUnit") => "bridgeUnit".into(),
            Self::Scalar(name) => format!("__r.{}()", scalar(name).1),
            Self::Named(name) => format!("{}(__r)", label(&format!("bridgeRead_{name}"))),
            Self::Object(name) => unreachable!("{name} is an object inside a value"),
            Self::Optional(ty) => format!("__r.optional {{ {} }}", ty.read()),
            Self::Array(ty) if **ty == BYTES => "__r.bytes()".into(),
            Self::Array(ty) => format!("__r.list {{ {} }}", ty.read()),
            Self::Set(ty) => format!("__r.set {{ {} }}", ty.read()),
            Self::Map(k, v) => format!("__r.map({{ {} }}) {{ {} }}", k.read(), v.read()),
            Self::Pair(a, b) => format!("bridgePair({}, {})", a.read(), b.read()),
            Self::Triple(a, b, c) => {
                format!("bridgeTriple({}, {}, {})", a.read(), b.read(), c.read())
            }
        }
    }
    /// Encode the expression `value`, a name or a path from one, into the writer `__w`.
    fn write(&self, value: &str) -> String {
        match self {
            Self::Scalar("BridgeUnit") => String::new(),
            Self::Scalar(name) => format!("__w.{}({value})", scalar(name).1),
            Self::Named(name) => {
                format!("{}(__w, {value})", label(&format!("bridgeWrite_{name}")))
            }
            Self::Object(name) => unreachable!("{name} is an object inside a value"),
            Self::Optional(ty) => format!("__w.optional({value}) {{ {} }}", ty.write("it")),
            Self::Array(ty) if **ty == BYTES => format!("__w.bytes({value})"),
            Self::Array(ty) | Self::Set(ty) => {
                format!("__w.list({value}) {{ {} }}", ty.write("it"))
            }
            Self::Map(k, v) => format!(
                "__w.map({value}) {{ {}; {} }}",
                k.write("it.key"),
                v.write("it.value")
            ),
            Self::Pair(a, b) => format!(
                "{}; {}",
                a.write(&format!("{value}.first")),
                b.write(&format!("{value}.second"))
            ),
            Self::Triple(a, b, c) => format!(
                "{}; {}; {}",
                a.write(&format!("{value}.first")),
                b.write(&format!("{value}.second")),
                c.write(&format!("{value}.third"))
            ),
        }
    }
    /// Convert the answer `result`, by the transport `NativeReturn` chose for this type.
    fn receive(&self, result: &str) -> String {
        match self {
            Self::Scalar("UInt32") => format!("{result}.number()"),
            Self::Scalar("String") => format!("{result}.string()"),
            Self::Object(name) => format!("{}({result}.handle())", alias(name)),
            Self::Optional(ty) if ty.is_sequence() => {
                format!("{result}.optional {{ {} }}", ty.receive("it"))
            }
            Self::Array(ty) if ty.is_sequence() => {
                format!("{result}.list {{ {} }}", ty.receive("it"))
            }
            ty => ty.decode(result),
        }
    }
    fn decode(&self, result: &str) -> String {
        format!("{result}.value {{ __r -> {} }}", self.read())
    }
    /// Whether a container of these is handed over one element at a time.
    fn is_sequence(&self) -> bool {
        matches!(self, Self::Object(_) | Self::Optional(_) | Self::Array(_))
    }
}

impl Failure {
    /// The exception's class, for the payload in the reader `__r`.
    fn kotlin(&self) -> Option<String> {
        match self {
            Self::Message => None,
            Self::Typed(name) => Some(format!(
                "{}({})",
                alias(&format!("{name}Exception")),
                Type::Named(name.clone()).read()
            )),
            Self::Value(ty) => Some(format!("BridgeFailure({})", ty.read())),
        }
    }
}

impl Parameter {
    fn kotlin_type(&self) -> String {
        match self {
            Self::Number => "kotlin.Long".into(),
            Self::Value(ty) | Self::Borrowed(ty) => ty.kotlin(),
            Self::Owned { object, optional } => {
                format!("{}{}", object.kotlin(), if *optional { "?" } else { "" })
            }
            Self::Signal { optional } => format!(
                "{}{}",
                declared("AbortSignal"),
                if *optional { "? = null" } else { "" }
            ),
            Self::Callback {
                arguments,
                optional,
            } => {
                let arguments: Vec<_> = arguments.iter().map(Type::kotlin).collect();
                let function = format!("({}) -> kotlin.Unit", arguments.join(", "));
                if *optional {
                    format!("({function})?")
                } else {
                    function
                }
            }
        }
    }
    /// Write the argument called `name`, as `Frame` reads it.
    fn kotlin_write(&self, name: &str, is_async: bool) -> String {
        match self {
            Self::Number => format!("__w.u32({name})"),
            Self::Value(ty) => format!("__w.value {{ {} }}", ty.write(name)),
            Self::Borrowed(_) => format!("__w.borrow({name})"),
            Self::Owned { .. } => format!("__w.move({name})"),
            // Cancelling the coroutine aborts a child, never the caller's own signal.
            Self::Signal { .. } if is_async => format!("__w.borrow(bridgeChild(__t, {name}))"),
            Self::Signal { .. } => format!("__w.borrow({name})"),
            Self::Callback {
                arguments,
                optional,
            } => {
                let names: Vec<_> = (0..arguments.len()).map(|i| format!("__{i}")).collect();
                let receive: String = arguments
                    .iter()
                    .zip(&names)
                    .map(|(ty, name)| format!("val {name} = {}; ", ty.receive("__a.next()")))
                    .collect();
                let body = |callback: &str| {
                    format!(
                        "{{ __a: BridgeArguments -> {receive}{{ {callback}({}) }} }}",
                        names.join(", ")
                    )
                };
                if *optional {
                    format!("__w.callback({name}?.let {{ __c -> {} }})", body("__c"))
                } else {
                    format!("__w.callback({})", body(name))
                }
            }
        }
    }
}

impl Function {
    fn kotlin(&self, export: usize) -> String {
        let name = label(self.name);
        let parameters = self
            .arguments
            .iter()
            .map(|a| format!("{}: {}", label(a.name), a.kind.kotlin_type()))
            .collect::<Vec<_>>()
            .join(", ");
        let frame = self
            .has_receiver()
            .then(|| "__w.borrow(this)".to_owned())
            .into_iter()
            .chain(
                self.arguments
                    .iter()
                    .map(|a| a.kind.kotlin_write(&label(a.name), self.is_async)),
            )
            .collect::<Vec<_>>()
            .join("; ");
        let call = format!("bridgeCall({export}) {{ __w -> {frame} }}");
        let ty = self.returns.kotlin();
        let checked = |result: &str| match self.failure.as_ref().and_then(Failure::kotlin) {
            Some(error) => format!("{result}.orThrow {{ __r -> {error} }}"),
            None => result.into(),
        };
        let returned = |result: &str| match self.stable {
            Some(stable) => format!(
                "{}.stable({export}, {}) {{ {} }}",
                checked(result),
                stable == Stable::Strong,
                self.returns.decode("it")
            ),
            None => self.returns.receive(&checked(result)),
        };
        if self.is_async {
            return format!(
                "suspend fun {name}({parameters}): {ty} =\n    bridgeAsync({}, {{ __t -> {call} }}) {{ __s -> {} }}\n",
                self.failure.is_some(),
                returned("__s")
            );
        }
        match self.role {
            Role::Constructor => format!(
                "constructor({parameters}) : this({}.handle())\n",
                checked(&call)
            ),
            Role::Getter => format!("val {name}: {ty}\n    get() = {}\n", returned(&call)),
            Role::Free | Role::Static | Role::Method => {
                format!(
                    "fun {name}({parameters}): {ty} =\n    {}\n",
                    returned(&call)
                )
            }
        }
    }
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|line| match line {
            "" => "\n".into(),
            line => format!("    {line}\n"),
        })
        .collect()
}

impl Definition {
    pub fn kotlin(&self) -> String {
        let mut out = format!(
            "// Generated by bridgerton. Every call belongs on the main thread; `suspend` functions go there themselves.
@file:Suppress(\"unused\", \"FunctionName\", \"PropertyName\", \"LocalVariableName\", \"ClassName\", \"UNUSED_EXPRESSION\")

package {PACKAGE}

import kotlin.Pair as bridgePair
import kotlin.Triple as bridgeTriple
import kotlin.Unit as bridgeUnit
import town.bridgerton.*
{imports}
/** The interface these bindings were generated from. */
internal val bridgeInterface = byteArrayOf({FINGERPRINT})

/** A signal that follows `parent`, and fires when the call it belongs to is cancelled. */
private fun bridgeChild(task: BridgeTask, parent: {signal}?): {signal} {{
    val controller = task.own({controller}.child_of(parent))
    task.onCancel {{ controller.abort() }}
    return task.own(controller.signal())
}}
",
            signal = declared("AbortSignal"),
            controller = alias("AbortController"),
            imports = self
                .objects
                .iter()
                .map(|object| object.name.to_owned())
                .chain(self.types.errors().iter().map(|name| format!("{name}Exception")))
                .map(|name| format!("import {} as {}\n", declared(&name), alias(&name)))
                .collect::<String>(),
        );
        for (index, object) in self.objects.iter().enumerate() {
            out += &self.kotlin_class(object, self.object_export(index));
        }
        for (index, function) in self.functions.iter().enumerate() {
            if function.role == Role::Free {
                out += &format!("\n{}", function.kotlin(self.function_export(index)));
            }
        }
        for (name, shape) in self.types.shapes() {
            out += &kotlin_shape(name, shape);
        }
        for name in self.types.errors() {
            let (exception, error) = (label(&format!("{name}Exception")), declared(name));
            out += &format!(
                "\nclass {exception}(val error: {error}) : BridgeError(error.toString())\n"
            );
        }
        out
    }

    fn kotlin_class(&self, object: &Object, free: usize) -> String {
        let (mut members, mut statics) = (String::new(), String::new());
        for (index, function) in self.methods(object) {
            let text = function.kotlin(self.function_export(index));
            if function.role == Role::Static {
                statics += &format!("\n{text}");
            } else {
                members += &format!("\n{text}");
            }
        }
        if !statics.is_empty() {
            members += &format!("\ncompanion object {{\n{}}}\n", indent(&statics));
        }
        format!(
            "\nclass {} internal constructor(handle: BridgeHandle) : BridgeObject(handle, {free}) {{\n{}}}\n",
            label(object.name),
            indent(&members)
        )
    }
}

/// `class` or, without fields to hold, `object`.
fn data(name: &str, fields: &[Field]) -> String {
    let name = label(name);
    if fields.is_empty() {
        return format!("data object {name}");
    }
    let fields = fields
        .iter()
        .map(|f| format!("val {}: {}", label(&f.name), f.ty.kotlin()))
        .collect::<Vec<_>>()
        .join(", ");
    format!("data class {name}({fields})")
}
fn construct(path: &str, fields: &[Field]) -> String {
    if fields.is_empty() {
        return path.into();
    }
    let values: Vec<_> = fields.iter().map(|f| f.ty.read()).collect();
    format!("{path}({})", values.join(", "))
}
fn write_fields(fields: &[Field]) -> String {
    fields
        .iter()
        .map(|f| format!("; {}", f.ty.write(&format!("__v.{}", label(&f.name)))))
        .collect()
}

/// A type's declaration and its codec.
fn kotlin_shape(name: &str, shape: &Shape) -> String {
    let path = declared(name);
    let (declaration, read, write) = match shape {
        Shape::Alias(ty) => (
            format!("typealias {} = {}\n", label(name), ty.kotlin()),
            ty.read(),
            ty.write("__v"),
        ),
        Shape::Record(fields) => (
            format!("{}\n", data(name, fields)),
            format!("__r.nested {{ {} }}", construct(&path, fields)),
            format!(
                "__w.nested {{ {} }}",
                write_fields(fields).trim_start_matches("; ")
            ),
        ),
        Shape::Enum(variants) if variants.iter().all(|v| v.fields.is_empty()) => {
            let cases: Vec<_> = variants.iter().map(|v| label(&v.name)).collect();
            (
                format!("enum class {} {{ {} }}\n", label(name), cases.join(", ")),
                format!(
                    "__r.nested {{ {path}.entries.getOrNull(__r.i32() - 1) ?: throw BridgeError(\"invalid enum tag\") }}"
                ),
                "__w.nested { __w.i32(__v.ordinal + 1) }".into(),
            )
        }
        Shape::Enum(variants) => {
            let mut declaration = format!("sealed interface {} {{\n", label(name));
            let mut read = String::from("__r.nested {\n    when (__r.i32()) {\n");
            let mut write = String::from("__w.nested {\n    when (__v) {\n");
            for (index, variant) in variants.iter().enumerate() {
                let case = format!("{path}.{}", label(&variant.name));
                let tag = index + 1;
                declaration += &format!("    {} : {path}\n", data(&variant.name, &variant.fields));
                read += &format!("        {tag} -> {}\n", construct(&case, &variant.fields));
                write += &format!(
                    "        is {case} -> {{ __w.i32({tag}){} }}\n",
                    write_fields(&variant.fields)
                );
            }
            read += "        else -> throw BridgeError(\"invalid enum tag\")\n    }\n}";
            write += "    }\n}";
            (declaration + "}\n", read, write)
        }
    };
    format!(
        "\n{declaration}\nprivate fun {}(__r: BridgeReader): {path} = {read}\n\nprivate fun {}(__w: BridgeWriter, __v: {path}) {{\n{}}}\n",
        label(&format!("bridgeRead_{name}")),
        label(&format!("bridgeWrite_{name}")),
        indent(&write)
    )
}

/// Build-tool entry point, like `bridgerton_generate_v1` for Swift.
/// # Safety
/// Each pointer must have that many readable UTF-8 bytes for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bridgerton_generate_kotlin_v1(
    path: *const u8,
    path_len: usize,
    package: *const u8,
    package_len: usize,
    library: *const u8,
    library_len: usize,
) -> u32 {
    let text = |data, len| {
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(data, len) })
            .map_err(|error| Error::new(error.to_string()))
    };
    let result = (|| -> Result<(), Error> {
        generate(
            std::path::Path::new(text(path, path_len)?),
            text(package, package_len)?,
            text(library, library_len)?,
        )?;
        Ok(())
    })();
    if let Err(error) = &result {
        eprintln!("bridgerton: {error}");
    }
    result.is_err().into()
}
