//! Native type discovery. Rust resolves aliases and concrete generic arguments;
//! the generator only renders the resulting value shapes.
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    Scalar(&'static str),
    /// A generated record, enum, or alias.
    Named(String),
    /// A generated class over a Rust object.
    Object(String),
    Optional(Box<Type>),
    Array(Box<Type>),
    Map(Box<Type>, Box<Type>),
    Set(Box<Type>),
    Pair(Box<Type>, Box<Type>),
    Triple(Box<Type>, Box<Type>, Box<Type>),
}
impl Type {
    fn identifier(&self) -> String {
        self.swift()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>()
            .trim_matches('_')
            .to_string()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: Type,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    pub name: String,
    pub fields: Vec<Field>,
    pub named: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    Alias(Type),
    Record(Vec<Field>),
    Enum(Vec<Variant>),
}
#[derive(Clone, Debug, Default)]
pub struct Registry {
    problems: Vec<String>,
    names: BTreeMap<String, &'static str>,
    shapes: BTreeMap<&'static str, (String, Shape)>,
    errors: BTreeSet<String>,
    visiting: BTreeSet<&'static str>,
}
pub trait NativeType {
    fn native_type(registry: &mut Registry) -> Type;
    // Most values use the binary codec. Primitive returns can keep their direct
    // ABI without making aliases or application declarations handle that choice.
    fn return_value(self) -> Result<crate::native::BridgeResult, crate::Error>
    where
        Self: crate::value::Value,
    {
        crate::native::value(&self)
    }
}
impl Registry {
    fn register(&mut self, name: &str, rust: &'static str) {
        let reserved = name.starts_with("Bridge")
            || matches!(
                name,
                "String"
                    | "Bool"
                    | "Int"
                    | "UInt"
                    | "Int8"
                    | "UInt8"
                    | "Int16"
                    | "UInt16"
                    | "Int32"
                    | "UInt32"
                    | "Int64"
                    | "UInt64"
                    | "Float"
                    | "Double"
                    | "Optional"
                    | "Array"
                    | "Dictionary"
                    | "Set"
                    | "Void"
                    | "Data"
                    | "Date"
                    | "UUID"
                    | "Task"
            );
        if reserved {
            self.problems
                .push(format!("reserved Swift type name: {name} ({rust})"));
        }
        if let Some(previous) = self.names.insert(name.into(), rust)
            && previous != rust
        {
            self.problems.push(format!(
                "Swift type collision: {name} is used by {previous} and {rust}"
            ));
        }
    }
    pub fn validate(&self) -> Result<(), crate::Error> {
        if self.problems.is_empty() {
            Ok(())
        } else {
            Err(crate::Error::new(self.problems.join("\n")))
        }
    }
    pub fn error<T: NativeType>(&mut self) -> Failure {
        match T::native_type(self) {
            Type::Named(name)
                if matches!(self.shape(&name), Some(Shape::Record(_) | Shape::Enum(_))) =>
            {
                self.errors.insert(name.clone());
                Failure::Typed(name)
            }
            ty => Failure::Value(ty),
        }
    }
    pub fn error_shape<T>(
        &mut self,
        name: &str,
        shape: impl FnOnce(&mut Self) -> Shape,
    ) -> Failure {
        self.named::<T>(name, vec![], shape);
        self.errors.insert(name.into());
        Failure::Typed(name.into())
    }

    pub fn object<T>(&mut self, name: &str) -> Type {
        let rust = std::any::type_name::<T>();
        self.register(name, rust);
        Type::Object(name.into())
    }

    pub fn named<T>(
        &mut self,
        base: &str,
        arguments: Vec<Type>,
        shape: impl FnOnce(&mut Self) -> Shape,
    ) -> Type {
        let rust = std::any::type_name::<T>();
        let name = if arguments.is_empty() {
            base.to_owned()
        } else {
            format!(
                "{}_{}",
                base,
                arguments
                    .iter()
                    .map(Type::identifier)
                    .collect::<Vec<_>>()
                    .join("_")
            )
        };
        self.register(&name, rust);
        if self.visiting.insert(rust) {
            let value = shape(self);
            self.shapes.insert(rust, (name.clone(), value));
        }
        Type::Named(name)
    }
    pub(crate) fn shapes(&self) -> impl Iterator<Item = &(String, Shape)> {
        self.shapes.values()
    }
    /// Names of the types some exported function throws.
    pub(crate) fn errors(&self) -> &BTreeSet<String> {
        &self.errors
    }
    pub(crate) fn shape(&self, name: &str) -> Option<&Shape> {
        let rust = self.names.get(name)?;
        self.shapes.get(rust).map(|(_, shape)| shape)
    }
}

/// How one argument crosses. `NativeArgument` implementations choose it, next to the ABI type
/// it describes, and every language renders it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parameter {
    /// A `u32`, as itself.
    Number,
    /// Encoded bytes, borrowed for the call.
    Value(Type),
    /// An object's handle; the host keeps its reference.
    Borrowed(Type),
    /// An object's handle and the reference it owns.
    Owned { object: Type, optional: bool },
    /// A borrowed `AbortSignal`. An async call gets a child that follows its cancellation.
    Signal { optional: bool },
    Callback {
        arguments: Vec<Type>,
        optional: bool,
    },
}

/// The error of a fallible export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// `bridgerton::Error`: a message, like a failed conversion.
    Message,
    /// A named record or enum.
    Typed(String),
    /// A scalar or collection.
    Value(Type),
}

macro_rules! scalar {
    ($($rust:ty => $swift:literal),* $(,)?)=>{$(impl crate::native::CallbackArguments for $rust { crate::__native_callback_value!(); } impl NativeType for $rust {fn native_type(_: &mut Registry)->Type {Type::Scalar($swift)}} impl crate::native::NativeReturn for $rust { crate::__native_value_return!(); }
impl crate::native::NativeArgument for $rust { crate::__native_value_argument!(); }
impl crate::native::NativeOptionalArgument for $rust { crate::__native_optional_value_argument!(); })*};
}
scalar!(u8=>"UInt8",u16=>"UInt16",u64=>"UInt64",usize=>"UInt64",i8=>"Int8",i16=>"Int16",i32=>"Int32",i64=>"Int64",f32=>"Float",f64=>"Double",bool=>"Bool");
impl NativeType for () {
    fn native_type(_: &mut Registry) -> Type {
        Type::Scalar("BridgeUnit")
    }
}
impl crate::native::NativeReturn for () {
    crate::__native_value_return!();
}
impl crate::native::NativeArgument for () {
    crate::__native_value_argument!();
}
impl crate::native::NativeOptionalArgument for () {
    crate::__native_optional_value_argument!();
}
impl<T: NativeType> NativeType for Option<T> {
    fn native_type(r: &mut Registry) -> Type {
        Type::Optional(Box::new(T::native_type(r)))
    }
}
impl<T: NativeType> NativeType for Vec<T> {
    fn native_type(r: &mut Registry) -> Type {
        Type::Array(Box::new(T::native_type(r)))
    }
}
impl<K: NativeType, V: NativeType> NativeType for BTreeMap<K, V> {
    fn native_type(r: &mut Registry) -> Type {
        Type::Map(Box::new(K::native_type(r)), Box::new(V::native_type(r)))
    }
}
impl<T: NativeType> NativeType for BTreeSet<T> {
    fn native_type(r: &mut Registry) -> Type {
        Type::Set(Box::new(T::native_type(r)))
    }
}
impl<A: NativeType, B: NativeType> NativeType for (A, B) {
    fn native_type(r: &mut Registry) -> Type {
        Type::Pair(Box::new(A::native_type(r)), Box::new(B::native_type(r)))
    }
}
impl<T: NativeType> NativeType for Box<T> {
    fn native_type(r: &mut Registry) -> Type {
        T::native_type(r)
    }
}
impl NativeType for chrono::DateTime<chrono::Utc> {
    fn native_type(_: &mut Registry) -> Type {
        Type::Scalar("BridgeTimestamp")
    }
}

macro_rules! direct_return {
    ($rust:ty, $swift:literal) => {
        impl crate::native::CallbackArguments for $rust {
            crate::__native_callback_value!();
        }
        impl crate::native::NativeReturn for $rust {
            crate::__native_value_return!();
        }
        impl crate::native::NativeOptionalArgument for $rust {
            crate::__native_optional_value_argument!();
        }
        impl NativeType for $rust {
            fn native_type(_: &mut Registry) -> Type {
                Type::Scalar($swift)
            }
            fn return_value(self) -> Result<crate::native::BridgeResult, crate::Error> {
                Ok(crate::native::IntoResult::into_result(self))
            }
        }
    };
}
direct_return!(u32, "UInt32");
direct_return!(String, "String");
// The one argument that is its own ABI type.
impl crate::native::NativeArgument for u32 {
    type Abi = u32;
    type Prepared = u32;
    unsafe fn prepare_native(value: u32) -> u32 {
        value
    }
    unsafe fn from_prepared(value: u32) -> Result<u32, crate::Error> {
        Ok(value)
    }
    fn parameter(_: &mut Registry) -> Parameter {
        Parameter::Number
    }
}
impl crate::native::NativeArgument for String {
    crate::__native_value_argument!();
}

impl<K: crate::value::Value + NativeType + Ord, V: crate::value::Value + NativeType>
    crate::native::NativeReturn for BTreeMap<K, V>
{
    crate::__native_value_return!();
}
impl<K: crate::value::Value + NativeType + Ord, V: crate::value::Value + NativeType>
    crate::native::NativeArgument for BTreeMap<K, V>
{
    crate::__native_value_argument!();
}
impl<K: crate::value::Value + NativeType + Ord, V: crate::value::Value + NativeType>
    crate::native::NativeOptionalArgument for BTreeMap<K, V>
{
    crate::__native_optional_value_argument!();
}
impl<T: crate::value::Value + NativeType + Ord> crate::native::NativeReturn for BTreeSet<T> {
    crate::__native_value_return!();
}
impl<T: crate::value::Value + NativeType + Ord> crate::native::NativeArgument for BTreeSet<T> {
    crate::__native_value_argument!();
}
impl<T: crate::value::Value + NativeType + Ord> crate::native::NativeOptionalArgument
    for BTreeSet<T>
{
    crate::__native_optional_value_argument!();
}
impl<A: crate::value::Value + NativeType, B: crate::value::Value + NativeType>
    crate::native::NativeReturn for (A, B)
{
    crate::__native_value_return!();
}
impl<A: crate::value::Value + NativeType, B: crate::value::Value + NativeType>
    crate::native::NativeArgument for (A, B)
{
    crate::__native_value_argument!();
}
impl<A: crate::value::Value + NativeType, B: crate::value::Value + NativeType>
    crate::native::NativeOptionalArgument for (A, B)
{
    crate::__native_optional_value_argument!();
}
impl crate::native::NativeReturn for chrono::DateTime<chrono::Utc> {
    crate::__native_value_return!();
}
impl crate::native::NativeArgument for chrono::DateTime<chrono::Utc> {
    crate::__native_value_argument!();
}
impl crate::native::NativeOptionalArgument for chrono::DateTime<chrono::Utc> {
    crate::__native_optional_value_argument!();
}

impl<A: NativeType, B: NativeType, C: NativeType> NativeType for (A, B, C) {
    fn native_type(r: &mut Registry) -> Type {
        Type::Triple(
            Box::new(A::native_type(r)),
            Box::new(B::native_type(r)),
            Box::new(C::native_type(r)),
        )
    }
}
impl<
    A: crate::value::Value + NativeType,
    B: crate::value::Value + NativeType,
    C: crate::value::Value + NativeType,
> crate::native::NativeReturn for (A, B, C)
{
    crate::__native_value_return!();
}
impl<
    A: crate::value::Value + NativeType,
    B: crate::value::Value + NativeType,
    C: crate::value::Value + NativeType,
> crate::native::NativeArgument for (A, B, C)
{
    crate::__native_value_argument!();
}
impl<
    A: crate::value::Value + NativeType,
    B: crate::value::Value + NativeType,
    C: crate::value::Value + NativeType,
> crate::native::NativeOptionalArgument for (A, B, C)
{
    crate::__native_optional_value_argument!();
}

impl<T: crate::native::NativeReturn<Success = T> + NativeType + 'static>
    crate::native::CallbackArguments for Vec<T>
{
    crate::__native_callback_value!();
}
impl<T: crate::native::NativeReturn<Success = T> + NativeType + 'static>
    crate::native::CallbackArguments for Option<T>
{
    crate::__native_callback_value!();
}
impl<T: crate::native::NativeReturn<Success = T> + NativeType + 'static>
    crate::native::CallbackArguments for Box<T>
{
    crate::__native_callback_value!();
}
impl<K: crate::value::Value + NativeType + Ord, V: crate::value::Value + NativeType>
    crate::native::CallbackArguments for BTreeMap<K, V>
{
    crate::__native_callback_value!();
}
impl<T: crate::value::Value + NativeType + Ord> crate::native::CallbackArguments for BTreeSet<T> {
    crate::__native_callback_value!();
}
impl crate::native::CallbackArguments for chrono::DateTime<chrono::Utc> {
    crate::__native_callback_value!();
}

impl<T: crate::value::Value + NativeType> crate::native::NativeArgument for Vec<T> {
    crate::__native_value_argument!();
}
impl<T: crate::value::Value + NativeType> crate::native::NativeOptionalArgument for Vec<T> {
    crate::__native_optional_value_argument!();
}
impl<T: crate::value::Value + NativeType> crate::native::NativeArgument for Box<T> {
    crate::__native_value_argument!();
}
impl<T: crate::value::Value + NativeType> crate::native::NativeOptionalArgument for Box<T> {
    crate::__native_optional_value_argument!();
}
impl<T: crate::value::Value + NativeType> crate::native::NativeOptionalArgument for Option<T> {
    crate::__native_optional_value_argument!();
}

impl NativeType for std::num::NonZeroU32 {
    fn native_type(registry: &mut Registry) -> Type {
        u32::native_type(registry)
    }
}
