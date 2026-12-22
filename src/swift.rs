//! The Swift language: a C header, main-actor wrappers, and value types from the same metadata
//! every other renderer reads.
use crate::{
    exports::{Argument, Definition, Function, Object, Role, Stable, Symbol},
    schema::{Failure, Parameter, Registry, Shape, Type, Variant},
};
use std::collections::BTreeSet;

impl Symbol {
    // Rust symbols carry the full module/type path. C aliases use its lossless hex
    // spelling, so equally named types in separate modules cannot collide at link time.
    fn swift(&self) -> String {
        let scope: String = self.scope.bytes().map(|b| format!("{b:02x}")).collect();
        format!("bridgerton_{scope}_{}", self.name)
    }
    fn declaration(&self, arguments: &[String]) -> String {
        let arguments = if arguments.is_empty() {
            "void".into()
        } else {
            arguments.join(", ")
        };
        let prefix = if cfg!(target_vendor = "apple") {
            "_"
        } else {
            ""
        };
        format!(
            "BridgeResult {}({arguments}) __asm__(\"{prefix}{}::{}\");\n",
            self.swift(),
            self.scope,
            self.name
        )
    }
}

impl Definition {
    pub fn header(&self) -> String {
        let objects = self
            .objects
            .iter()
            .map(|object| object.free.declaration(&["const void *handle".into()]));
        let functions = self.functions.iter().map(|function| {
            let handle = function
                .has_receiver()
                .then(|| "const void *handle".to_owned());
            let arguments = function.arguments.iter().map(|argument| {
                let ty = match argument.kind {
                    Parameter::Number => "uint32_t",
                    Parameter::Value(_) => "BridgeBytes",
                    Parameter::Borrowed(_) | Parameter::Owned { .. } | Parameter::Signal { .. } => {
                        "const void *"
                    }
                    Parameter::Callback { .. } => "BridgeHostCallback",
                };
                format!("{ty} argument_{}", argument.name)
            });
            function
                .symbol
                .declaration(&handle.into_iter().chain(arguments).collect::<Vec<_>>())
        });
        objects.chain(functions).collect()
    }

    /// Classes and functions. The value types are `types.swift()`.
    pub fn swift(&self) -> String {
        let functions = self
            .functions
            .iter()
            .filter(|function| function.role == Role::Free)
            .map(|function| format!("\n@MainActor\n{}", function.swift()));
        self.objects
            .iter()
            .map(|object| self.swift_class(object))
            .chain(functions)
            .collect()
    }

    fn swift_class(&self, object: &Object) -> String {
        let name = object.name;
        let methods: String = self.methods(object).map(|(_, f)| f.swift()).collect();
        format!(
            "\n@MainActor public final class `{name}`: BridgeObject {{
    fileprivate var __bridgertonOwnedHandle: UnsafeRawPointer?
    fileprivate var __bridgertonHandle: UnsafeRawPointer {{ guard let value = __bridgertonOwnedHandle else {{ preconditionFailure(\"bridgerton: object was consumed\") }}; return value }}
    fileprivate func __bridgertonTakeHandle() -> UnsafeRawPointer {{ let value = __bridgertonHandle; __bridgertonOwnedHandle = nil; return value }}
    internal init(bridgeHandle: UnsafeRawPointer) {{ _ = BridgeInterface.checked; __bridgertonOwnedHandle = bridgeHandle }}
    isolated deinit {{ if let handle = __bridgertonOwnedHandle {{ _ = try! bridgeNumber({}(handle)) }} }}
}}\n\nextension `{name}` {{\n{methods}}}\n",
            object.free.swift()
        )
    }
}

fn payloads(arguments: &[Type]) -> String {
    arguments
        .iter()
        .map(Type::swift)
        .collect::<Vec<_>>()
        .join(", ")
}

impl Argument {
    fn swift_type(&self) -> String {
        match &self.kind {
            Parameter::Number => "UInt32".into(),
            Parameter::Value(ty) | Parameter::Borrowed(ty) => ty.swift(),
            Parameter::Owned { object, optional } => {
                format!("{}{}", object.swift(), if *optional { "?" } else { "" })
            }
            Parameter::Signal { optional } => {
                format!("`AbortSignal`{}", if *optional { "? = nil" } else { "" })
            }
            Parameter::Callback {
                arguments,
                optional: false,
            } => format!("@escaping @MainActor ({}) -> Void", payloads(arguments)),
            Parameter::Callback {
                arguments,
                optional: true,
            } => format!("(@MainActor ({}) -> Void)?", payloads(arguments)),
        }
    }
    /// The C argument, given the wrapping below.
    fn swift_value(&self) -> String {
        let name = format!("argument_{}", self.name);
        match &self.kind {
            Parameter::Number => name,
            Parameter::Value(_) => format!("__bytes_{name}"),
            Parameter::Borrowed(_) | Parameter::Signal { optional: false } => {
                format!("{name}.__bridgertonHandle")
            }
            Parameter::Signal { optional: true } => format!("{name}?.__bridgertonHandle"),
            Parameter::Owned { optional, .. } => format!(
                "{name}{}.__bridgertonTakeHandle()",
                if *optional { "?" } else { "" }
            ),
            Parameter::Callback {
                arguments,
                optional: false,
            } => format!("bridgeCallback{}({name})", arguments.len()),
            Parameter::Callback {
                arguments,
                optional: true,
            } => format!(
                "{name}.map {{ bridgeCallback{}($0) }} ?? BridgeHostCallback(context: 0, invoke: nil, release: nil)",
                arguments.len()
            ),
        }
    }
    /// What must surround the C call for that argument to stay valid through it.
    fn swift_wrap(&self, call: String) -> String {
        let name = format!("argument_{}", self.name);
        match &self.kind {
            Parameter::Value(_) => {
                format!("try withBridgeValue({name}) {{ __bytes_{name} in {call} }}")
            }
            Parameter::Borrowed(_) | Parameter::Signal { .. } => {
                format!("withExtendedLifetime({name}) {{ {call} }}")
            }
            Parameter::Number | Parameter::Owned { .. } | Parameter::Callback { .. } => call,
        }
    }
}

impl Function {
    fn swift(&self) -> String {
        let name = self.name;
        let args = self
            .arguments
            .iter()
            .map(|a| format!("`{0}` argument_{0}: {1}", a.name, a.swift_type()))
            .collect::<Vec<_>>()
            .join(", ");
        let receiver = self.has_receiver().then(|| "__bridgertonHandle".to_owned());
        let values = receiver
            .into_iter()
            .chain(self.arguments.iter().map(Argument::swift_value))
            .collect::<Vec<_>>()
            .join(", ");
        let mut invocation = format!("{}({values})", self.symbol.swift());
        if self.has_receiver() {
            invocation = format!("withExtendedLifetime((self)) {{ {invocation} }}");
        }
        for argument in self.arguments.iter().rev() {
            invocation = argument.swift_wrap(invocation);
        }
        // The attempt below covers the whole expression.
        let invocation = invocation.strip_prefix("try ").unwrap_or(&invocation);

        let unit = self.returns == Type::Scalar("BridgeUnit");
        let ty = if unit {
            "Void".into()
        } else {
            self.returns.swift()
        };
        let (throws, attempt) = match self.failure {
            Some(_) => (" throws", "try"),
            None => ("", "try!"),
        };
        let check = |call: &str| match &self.failure {
            Some(Failure::Typed(error)) => {
                format!("bridgeTypedResult({call}, as: `{error}`.self)")
            }
            Some(Failure::Value(ty)) => {
                format!(
                    "bridgeTypedResult({call}, as: BridgeFailure<{}>.self)",
                    ty.swift()
                )
            }
            Some(Failure::Message) | None => call.into(),
        };
        if self.role == Role::Constructor {
            return format!(
                "    public convenience init({args}){throws} {{\n        _ = BridgeInterface.checked\n        self.init(bridgeHandle: {attempt} bridgeHandle({}))\n    }}\n",
                check(invocation)
            );
        }
        let mut out = if self.role == Role::Getter {
            format!("    public var `{name}`: {ty} {{ get{throws} {{\n")
        } else {
            format!(
                "    public {}func `{name}`({args}){}{throws} -> {ty} {{\n",
                if self.role == Role::Static {
                    "static "
                } else {
                    ""
                },
                if self.is_async { " async" } else { "" }
            )
        };
        out += "        _ = BridgeInterface.checked\n";
        let result = if self.is_async {
            let mut signals = Vec::new();
            for argument in &self.arguments {
                let Parameter::Signal { optional } = argument.kind else {
                    continue;
                };
                let name = format!("argument_{}", argument.name);
                let ty = if optional { ": AbortSignal?" } else { "" };
                out += &format!(
                    "        let __abort_{name} = AbortController.child_of(signal: {name})\n        let {name}{ty} = __abort_{name}.signal()\n"
                );
                signals.push(format!("__abort_{name}"));
            }
            out += &format!("        let task = {attempt} bridgeHandle({invocation})\n");
            format!(
                "await bridgeAwait(task, cancellable: {}, abortControllers: [{}])",
                self.failure.is_some(),
                signals.join(", ")
            )
        } else {
            invocation.into()
        };
        let result = check(&result);
        let decoder = if self.stable.is_some() {
            "bridgeValue"
        } else {
            self.returns.swift_decoder()
        };
        let result = if let Some(stable) = self.stable {
            // A local enum scopes storage to this exact function, including
            // free functions and methods exported from separate impl blocks.
            out += &format!(
                "        enum Stable {{ @MainActor static let cache = BridgeStableCache<{}>(strong: {}) }}\n",
                self.returns.swift(),
                stable == Stable::Strong
            );
            format!("Stable.cache.receive({result}, decode: {decoder})")
        } else {
            format!("{decoder}({result})")
        };
        out += &if unit {
            format!("        let _: BridgeUnit = {attempt} {result}\n")
        } else {
            format!("        return {attempt} {result}\n")
        };
        out += "    }\n";
        if self.role == Role::Getter {
            out += "    }\n";
        }
        out
    }
}

impl Type {
    pub fn swift(&self) -> String {
        match self {
            Self::Scalar(s) => s.to_string(),
            Self::Named(s) | Self::Object(s) => format!("`{s}`"),
            Self::Optional(t) => format!("Optional<{}>", t.swift()),
            Self::Array(t) => format!("Array<{}>", t.swift()),
            Self::Map(k, v) => format!("Dictionary<{}, {}>", k.swift(), v.swift()),
            Self::Set(t) => format!("Swift.Set<{}>", t.swift()),
            Self::Triple(a, b, c) => {
                format!("BridgeTriple<{}, {}, {}>", a.swift(), b.swift(), c.swift())
            }
            Self::Pair(a, b) => format!("BridgePair<{}, {}>", a.swift(), b.swift()),
        }
    }

    /// How a return of this type arrives; see `NativeReturn`.
    fn swift_decoder(&self) -> &'static str {
        match self {
            Self::Scalar("UInt32") => "bridgeNumber",
            Self::Scalar("String") => "bridgeString",
            Self::Object(_) | Self::Optional(_) | Self::Array(_) => "bridgeReturn",
            _ => "bridgeValue",
        }
    }
}

impl Registry {
    pub fn swift(&self) -> String {
        let mut swift: String = self
            .shapes()
            .map(|(name, shape)| render(self, name, shape))
            .collect();
        for name in self.errors() {
            swift += &format!("\nextension `{name}`: Swift.Error {{}}\n");
        }
        swift
    }

    // Follow only inline Swift storage. Collections and object references break
    // layout cycles; Optional, pairs, records, and aliases do not. Rust Box<T>
    // is erased in Swift, so its pointee participates in this analysis.
    fn reaches(
        &self,
        ty: &Type,
        target: &str,
        seen: &mut BTreeSet<String>,
        through_enums: bool,
    ) -> bool {
        match ty {
            Type::Named(name) => {
                if name == target {
                    return true;
                }
                if !seen.insert(name.clone()) {
                    return false;
                }
                match self.shape(name) {
                    Some(Shape::Alias(ty)) => self.reaches(ty, target, seen, through_enums),
                    Some(Shape::Record(fields)) => fields
                        .iter()
                        .any(|f| self.reaches(&f.ty, target, seen, through_enums)),
                    Some(Shape::Enum(_)) if !through_enums => false,
                    Some(Shape::Enum(variants)) => variants
                        .iter()
                        .flat_map(|v| &v.fields)
                        .any(|f| self.reaches(&f.ty, target, seen, through_enums)),
                    None => false,
                }
            }
            Type::Optional(ty) => self.reaches(ty, target, seen, through_enums),
            Type::Triple(a, b, c) => {
                self.reaches(a, target, seen, through_enums)
                    || self.reaches(b, target, seen, through_enums)
                    || self.reaches(c, target, seen, through_enums)
            }
            Type::Pair(a, b) => {
                self.reaches(a, target, seen, through_enums)
                    || self.reaches(b, target, seen, through_enums)
            }
            // A bridged object is a Swift class reference.
            Type::Object(_) | Type::Scalar(_) | Type::Array(_) | Type::Map(_, _) | Type::Set(_) => {
                false
            }
        }
    }

    fn indirect(&self, name: &str, variant: &Variant) -> bool {
        variant
            .fields
            .iter()
            .any(|f| self.reaches(&f.ty, name, &mut BTreeSet::new(), true))
    }
}
fn label(s: &str) -> String {
    format!("`{}`", s.trim_start_matches("r#"))
}
fn render(registry: &Registry, name: &str, shape: &Shape) -> String {
    let mut out = String::new();
    let escaped = label(name);
    match shape {
        Shape::Alias(ty) => {
            out += &format!("public typealias {escaped} = {}\n", ty.swift());
        }
        Shape::Record(fields) => {
            out += &format!("\npublic struct {escaped}: Hashable, Sendable {{\n");
            for f in fields {
                if registry.reaches(&f.ty, name, &mut BTreeSet::new(), false) {
                    out += "    @BridgeIndirect\n";
                }
                out += &format!("    public var {}: {}\n", label(&f.name), f.ty.swift());
            }
            out += &format!(
                "    public init({}) {{\n",
                fields
                    .iter()
                    .map(|f| format!("{}: {}", label(&f.name), f.ty.swift()))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            for f in fields {
                out += &format!("        self.{0} = {0}\n", label(&f.name));
            }
            out += "    }\n}\n";
            out += &format!(
                "extension {escaped}: BridgeValue {{\n    internal static func bridgeRead(_ reader: inout BridgeReader) throws -> Self {{\n        try reader.nested {{ reader in Self({}) }}\n    }}\n    internal func bridgeWrite(_ writer: inout BridgeWriter) throws {{\n        try writer.nested {{ writer in\n",
                fields
                    .iter()
                    .map(|f| format!("{}: try reader.read()", f.name.trim_start_matches("r#")))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            for f in fields {
                out += &format!(
                    "            try self.{}.bridgeWrite(&writer)\n",
                    label(&f.name)
                );
            }
            out += "        }\n    }\n}\n";
        }
        Shape::Enum(variants) => {
            out += &format!("\npublic enum {escaped}: Hashable, Sendable {{\n");
            for v in variants {
                let indirect = if registry.indirect(name, v) {
                    "indirect "
                } else {
                    ""
                };
                out += &format!("    {indirect}case {}", label(&v.name));
                if !v.fields.is_empty() {
                    out += &format!(
                        "({})",
                        v.fields
                            .iter()
                            .map(|f| if v.named {
                                format!("{}: {}", label(&f.name), f.ty.swift())
                            } else {
                                f.ty.swift()
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                out += "\n";
            }
            out += &format!(
                "}}\nextension {escaped}: BridgeValue {{\n    internal static func bridgeRead(_ reader: inout BridgeReader) throws -> Self {{\n        try reader.nested {{ reader in\n            switch try UInt32.bridgeRead(&reader) {{\n"
            );
            for (i, v) in variants.iter().enumerate() {
                out += &format!("            case {}: return .{}", i + 1, label(&v.name));
                if !v.fields.is_empty() {
                    out += &format!(
                        "({})",
                        v.fields
                            .iter()
                            .map(|f| if v.named {
                                format!("{}: try reader.read()", f.name.trim_start_matches("r#"))
                            } else {
                                "try reader.read()".into()
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                out += "\n";
            }
            out += "            default: throw BridgeError(description: \"invalid enum tag\")\n            }\n        }\n    }\n    internal func bridgeWrite(_ writer: inout BridgeWriter) throws {\n        try writer.nested { writer in\n            switch self {\n";
            for (i, v) in variants.iter().enumerate() {
                out += &format!(
                    "            case {}.{}",
                    if v.fields.is_empty() { "" } else { "let " },
                    label(&v.name)
                );
                if !v.fields.is_empty() {
                    out += &format!(
                        "({})",
                        (0..v.fields.len())
                            .map(|i| format!("field_{i}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                out += &format!(
                    ":\n                try UInt32({}).bridgeWrite(&writer)\n",
                    i + 1
                );
                for i in 0..v.fields.len() {
                    out += &format!("                try field_{i}.bridgeWrite(&writer)\n");
                }
            }
            out += "            }\n        }\n    }\n}\n";
        }
    }
    out
}
