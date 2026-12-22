//! Generated declarations register themselves across crates and impl blocks.
//! Only metadata factories are shared; application objects remain thread-confined.
//!
//! The metadata is one description of each export, whatever the language: `swift` and `kotlin`
//! render it.
use crate::{
    Error,
    native::{NativeReturn, Thunk},
    schema::{Failure, NativeType, Parameter, Registry, Type},
};
use std::collections::{BTreeMap, BTreeSet};

/// A C entry point. `scope` is the full Rust path that qualifies its name.
pub struct Symbol {
    pub scope: &'static str,
    pub name: &'static str,
}

/// An opaque type: a class in every language.
pub struct Object {
    pub name: &'static str,
    pub free: Symbol,
    pub thunk: Thunk,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Outside any class.
    Free,
    Static,
    Method,
    Getter,
    Constructor,
}

/// How long a host keeps the results of a `stable` export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stable {
    Weak,
    Strong,
}

pub struct Argument {
    pub name: &'static str,
    pub kind: Parameter,
}

pub struct Function {
    /// The class it belongs to; meaningless for `Role::Free`.
    pub class: &'static str,
    pub name: &'static str,
    pub role: Role,
    pub symbol: Symbol,
    pub thunk: Thunk,
    pub is_async: bool,
    pub stable: Option<Stable>,
    pub arguments: Vec<Argument>,
    pub returns: Type,
    /// None when the Rust signature isn't a `Result`.
    pub failure: Option<Failure>,
}
impl Function {
    pub(crate) fn has_receiver(&self) -> bool {
        matches!(self.role, Role::Method | Role::Getter)
    }
}

/// Resolves a signature's return through Rust's traits, `Result` aliases included.
#[doc(hidden)]
pub fn returns<R: NativeReturn>(registry: &mut Registry) -> (Type, Option<Failure>) {
    (R::Success::native_type(registry), R::failure(registry))
}

/// Everything a library exports, in an order that doesn't depend on linking.
pub struct Definition {
    pub objects: Vec<Object>,
    pub functions: Vec<Function>,
    pub types: Registry,
}

/// Exports are also numbered, for hosts that call through one entry point: the built-in ones,
/// then objects (their destructors), then functions.
impl Definition {
    const BUILTINS: usize = 4;

    pub(crate) fn object_export(&self, index: usize) -> usize {
        Self::BUILTINS + index
    }
    pub(crate) fn function_export(&self, index: usize) -> usize {
        self.object_export(self.objects.len() + index)
    }
    #[cfg(any(target_os = "android", target_os = "macos", target_os = "linux"))]
    pub(crate) fn thunks(&self, builtins: [Thunk; Self::BUILTINS]) -> Vec<Thunk> {
        let objects = self.objects.iter().map(|object| object.thunk);
        let functions = self.functions.iter().map(|function| function.thunk);
        builtins
            .into_iter()
            .chain(objects)
            .chain(functions)
            .collect()
    }

    /// A class's functions, with their positions.
    pub(crate) fn methods(&self, object: &Object) -> impl Iterator<Item = (usize, &Function)> {
        let class = object.name;
        self.functions
            .iter()
            .enumerate()
            .filter(move |(_, f)| f.role != Role::Free && f.class == class)
    }
}

enum Item {
    Object(fn(&mut Registry) -> Object),
    Functions(fn(&mut Registry) -> Vec<Function>),
}

#[doc(hidden)]
pub struct Export {
    rust_type: fn() -> &'static str,
    name: &'static str,
    item: Item,
}
impl Export {
    pub const fn object<T>(name: &'static str, define: fn(&mut Registry) -> Object) -> Self {
        Self {
            rust_type: std::any::type_name::<T>,
            name,
            item: Item::Object(define),
        }
    }
    /// The functions of one impl of `T`, or one free function named by a marker type.
    pub const fn functions<T>(
        name: &'static str,
        define: fn(&mut Registry) -> Vec<Function>,
    ) -> Self {
        Self {
            rust_type: std::any::type_name::<T>,
            name,
            item: Item::Functions(define),
        }
    }
}
inventory::collect!(Export);

/// Collect all linked exports, independent of registration/link order.
pub fn definition() -> Result<Definition, Error> {
    collect(inventory::iter::<Export>.into_iter())
}

fn collect<'a>(exports: impl Iterator<Item = &'a Export>) -> Result<Definition, Error> {
    let mut types = Registry::default();
    let mut objects = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut functions = Vec::new();
    for export in exports {
        let rust = (export.rust_type)();
        if export.name.starts_with("Bridge") || export.name.starts_with("__bridgerton") {
            return Err(Error::new(format!(
                "reserved Swift export name: {}",
                export.name
            )));
        }
        match export.item {
            Item::Object(define) => {
                if objects.insert(rust, define(&mut types)).is_some() {
                    return Err(Error::new(format!("object declared twice: {rust}")));
                }
                if !names.insert(export.name) {
                    return Err(Error::new(format!(
                        "duplicate Swift object name: {}",
                        export.name
                    )));
                }
            }
            Item::Functions(define) => {
                functions.extend(
                    define(&mut types)
                        .into_iter()
                        .map(|f| (rust, export.name, f)),
                );
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut constructors = BTreeSet::new();
    for (rust, name, function) in &functions {
        if function.role == Role::Free {
            if !names.insert(name) {
                return Err(Error::new(format!("duplicate Swift export name: {name}")));
            }
            continue;
        }
        let Some(object) = objects.get(rust) else {
            return Err(Error::new(format!(
                "exported impl has no bridged object declaration: {rust}"
            )));
        };
        if object.name != *name {
            return Err(Error::new(format!(
                "impl and object use different Swift names for {rust}"
            )));
        }
        let method = function.name;
        if method.starts_with("__bridgerton") || method == "bridgeReceive" {
            return Err(Error::new(format!(
                "reserved Swift method name: {rust}::{method}"
            )));
        }
        if !seen.insert((rust, method)) {
            return Err(Error::new(format!(
                "duplicate exported method: {rust}::{method}"
            )));
        }
        if function.role == Role::Constructor {
            assert_eq!(
                function.returns,
                Type::Object(object.name.into()),
                "constructor must return its object type"
            );
            if !constructors.insert(rust) {
                return Err(Error::new(format!(
                    "multiple constructors exported for {rust}"
                )));
            }
        }
    }
    types.validate()?;
    let mut functions: Vec<_> = functions.into_iter().map(|(_, _, f)| f).collect();
    functions.sort_by_key(|f| (f.class, f.name));
    Ok(Definition {
        objects: objects.into_values().collect(),
        functions,
        types,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Object;
    struct Other;

    fn class<T>(types: &mut Registry) -> super::Object {
        types.object::<T>("Object");
        super::Object {
            name: "Object",
            free: symbol("free"),
            thunk: |_| unreachable!(),
        }
    }
    fn symbol(name: &'static str) -> Symbol {
        Symbol {
            scope: "crate::Object",
            name,
        }
    }
    fn method(name: &'static str, role: Role) -> Vec<Function> {
        vec![Function {
            class: "Object",
            name,
            role,
            symbol: symbol(name),
            thunk: |_| unreachable!(),
            is_async: false,
            stable: None,
            arguments: vec![],
            returns: Type::Object("Object".into()),
            failure: None,
        }]
    }

    #[test]
    fn split_impls_have_one_owner_and_deterministic_output() {
        let entries = [
            Export::functions::<Object>("Object", |_| method("second", Role::Method)),
            Export::object::<Object>("Object", class::<Object>),
            Export::functions::<Object>("Object", |_| method("first", Role::Constructor)),
        ];
        let forward = collect(entries.iter()).unwrap();
        let reverse = collect(entries.iter().rev()).unwrap();
        let names: Vec<_> = forward.functions.iter().map(|f| f.name).collect();
        assert_eq!(names, ["first", "second"]);
        assert_eq!(forward.header(), reverse.header());
        assert_eq!(forward.swift(), reverse.swift());
        assert_eq!(forward.kotlin(), reverse.kotlin());
        assert_eq!(forward.swift().matches("class `Object`").count(), 1);
        assert_eq!(forward.kotlin().matches("class `Object`").count(), 1);
    }

    fn error(entries: &[Export]) -> String {
        match collect(entries.iter()) {
            Err(error) => error.to_string(),
            Ok(_) => panic!("expected invalid exports to fail"),
        }
    }

    #[test]
    fn impl_requires_an_object_declaration() {
        assert!(
            error(&[Export::functions::<Object>("Object", |_| method(
                "first",
                Role::Method
            ))])
            .contains("no bridged object declaration")
        );
    }

    #[test]
    fn constructors_and_methods_are_checked_across_impls() {
        assert!(
            error(&[
                Export::object::<Object>("Object", class::<Object>),
                Export::functions::<Object>("Object", |_| method("new", Role::Constructor)),
                Export::functions::<Object>("Object", |_| method("create", Role::Constructor)),
            ])
            .contains("multiple constructors")
        );
        assert!(
            error(&[
                Export::object::<Object>("Object", class::<Object>),
                Export::functions::<Object>("Object", |_| method("method", Role::Method)),
                Export::functions::<Object>("Object", |_| method("method", Role::Method)),
            ])
            .contains("duplicate exported method")
        );
    }

    #[test]
    fn conflicting_object_names_fail_generation() {
        assert!(
            error(&[
                Export::object::<Object>("Object", class::<Object>),
                Export::object::<Other>("Object", class::<Other>),
            ])
            .contains("duplicate Swift object name")
        );
        assert!(
            error(&[
                Export::object::<Object>("Object", class::<Object>),
                Export::functions::<Object>("Different", |_| method("first", Role::Method)),
            ])
            .contains("different Swift names")
        );
    }
}
