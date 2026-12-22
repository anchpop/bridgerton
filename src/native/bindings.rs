//! Type-directed method transport. Rust resolves aliases before choosing these impls.
use super::*;
use crate::{
    schema::{Failure, NativeType, Parameter, Registry},
    value::Value,
};

pub trait NativeError: Sized {
    fn into_error_result(self) -> Result<BridgeResult, Error>;
    fn failure(registry: &mut Registry) -> Failure;
}
impl<T: Value + NativeType> NativeError for T {
    fn into_error_result(self) -> Result<BridgeResult, Error> {
        let mut result = value(&self)?;
        result.status = TYPED_ERROR;
        Ok(result)
    }
    fn failure(registry: &mut Registry) -> Failure {
        registry.error::<T>()
    }
}
impl NativeError for Error {
    fn into_error_result(self) -> Result<BridgeResult, Error> {
        Err(self)
    }
    fn failure(_: &mut Registry) -> Failure {
        Failure::Message
    }
}

#[diagnostic::on_unimplemented(
    message = "stable returns must be transparent bridge values, not opaque handles"
)]
pub trait StableReturn: NativeReturn {
    fn into_stable_return(self) -> Result<BridgeResult, Error>;
}
impl<T: Value + NativeReturn> StableReturn for T {
    fn into_stable_return(self) -> Result<BridgeResult, Error> {
        let bytes = crate::value::encode(&self)?;
        let hash = xxhash_rust::xxh3::xxh3_128(&bytes);
        Ok(BridgeResult {
            data: Buffer::new(bytes),
            hash_lo: hash as u64,
            hash_hi: (hash >> 64) as u64,
            ..BridgeResult::empty(OK)
        })
    }
}
impl<T: Value + NativeReturn, E: NativeError> StableReturn for Result<T, E> {
    fn into_stable_return(self) -> Result<BridgeResult, Error> {
        match self {
            Ok(value) => value.into_stable_return(),
            Err(error) => error.into_error_result(),
        }
    }
}

pub trait NativeReturn: Sized {
    type Success: NativeType;
    fn into_native_return(self) -> Result<BridgeResult, Error>;
    fn return_array(values: Vec<Self>) -> Result<BridgeResult, Error>
    where
        Self: 'static,
    {
        super::returns::sequence(values)
    }
    fn return_optional(value: Option<Self>) -> Result<BridgeResult, Error>
    where
        Self: 'static,
    {
        super::returns::sequence(value.into_iter().collect())
    }
    /// None for a return that isn't a `Result`.
    fn failure(_: &mut Registry) -> Option<Failure> {
        None
    }
}
impl<T: NativeReturn, E: NativeError> NativeReturn for Result<T, E> {
    type Success = T::Success;
    fn into_native_return(self) -> Result<BridgeResult, Error> {
        match self {
            Ok(value) => value.into_native_return(),
            Err(error) => error.into_error_result(),
        }
    }
    fn failure(registry: &mut Registry) -> Option<Failure> {
        assert!(
            T::failure(registry).is_none(),
            "nested Result returns are unsupported"
        );
        Some(E::failure(registry))
    }
}

#[diagnostic::on_unimplemented(
    message = "borrowed native arguments must be bridged objects; pass ordinary values by ownership"
)]
pub trait NativeObject: NativeType {}

/// The wrapper owns this storage for the entire call, including async suspension.
pub trait NativeBorrowed {
    type Owned: NativeArgument;
    fn borrow(value: &Self::Owned) -> &Self;
}
impl NativeBorrowed for str {
    type Owned = String;
    fn borrow(value: &String) -> &str {
        value
    }
}
impl<T> NativeBorrowed for [T]
where
    Vec<T>: NativeArgument,
{
    type Owned = Vec<T>;
    fn borrow(value: &Vec<T>) -> &[T] {
        value
    }
}
pub struct BorrowedObject<T>(Rc<T>);
impl<T: NativeObject> NativeBorrowed for T {
    type Owned = BorrowedObject<T>;
    fn borrow(value: &BorrowedObject<T>) -> &T {
        &value.0
    }
}
impl<T: NativeObject> NativeArgument for BorrowedObject<T> {
    type Abi = *const c_void;
    type Prepared = Self;
    unsafe fn prepare_native(value: Self::Abi) -> Self {
        Self(unsafe { borrow_object(value) })
    }
    unsafe fn from_prepared(value: Self) -> Result<Self, Error> {
        Ok(value)
    }
    fn parameter(registry: &mut Registry) -> Parameter {
        Parameter::Borrowed(T::native_type(registry))
    }
}

pub trait NativeArgument: Sized {
    type Abi: FrameValue;
    type Prepared;
    /// # Safety
    /// The ABI value must satisfy the generated caller's ownership and pointer contracts.
    unsafe fn prepare_native(value: Self::Abi) -> Self::Prepared;
    /// # Safety
    /// Prepared borrowed buffers must remain valid until decoding finishes.
    unsafe fn from_prepared(value: Self::Prepared) -> Result<Self, Error>;
    fn parameter(registry: &mut Registry) -> Parameter;
}
pub trait NativeOptionalArgument: Sized {
    type Abi: FrameValue;
    type Prepared;
    /// # Safety
    /// The input must satisfy this type's ABI and ownership contract.
    unsafe fn prepare_optional(value: Self::Abi) -> Self::Prepared;
    /// # Safety
    /// Borrowed buffers in the prepared value must remain valid for decoding.
    unsafe fn from_optional(value: Self::Prepared) -> Result<Option<Self>, Error>;
    fn optional_parameter(registry: &mut Registry) -> Parameter;
}
impl<T: NativeOptionalArgument> NativeArgument for Option<T> {
    type Abi = T::Abi;
    type Prepared = T::Prepared;
    unsafe fn prepare_native(value: Self::Abi) -> Self::Prepared {
        unsafe { T::prepare_optional(value) }
    }
    unsafe fn from_prepared(value: Self::Prepared) -> Result<Self, Error> {
        unsafe { T::from_optional(value) }
    }
    fn parameter(registry: &mut Registry) -> Parameter {
        T::optional_parameter(registry)
    }
}
impl<T: super::CallbackArguments + 'static> NativeArgument for Callback<T> {
    type Abi = HostCallback;
    type Prepared = HostCallback;
    unsafe fn prepare_native(value: Self::Abi) -> Self::Prepared {
        value
    }
    unsafe fn from_prepared(value: Self::Prepared) -> Result<Self, Error> {
        if value.invoke.is_none() || value.release.is_none() {
            return Err(Error::new("missing callback"));
        }
        Ok(unsafe { Callback::from_host(value) })
    }
    fn parameter(registry: &mut Registry) -> Parameter {
        Parameter::Callback {
            arguments: T::callback_types(registry),
            optional: false,
        }
    }
}
impl<T: super::CallbackArguments + 'static> NativeOptionalArgument for Callback<T> {
    type Abi = HostCallback;
    type Prepared = HostCallback;
    unsafe fn prepare_optional(value: Self::Abi) -> Self::Prepared {
        value
    }
    unsafe fn from_optional(value: Self::Prepared) -> Result<Option<Self>, Error> {
        if value.invoke.is_none() && value.release.is_none() && value.context == 0 {
            return Ok(None);
        }
        unsafe { Callback::<T>::from_prepared(value) }.map(Some)
    }
    fn optional_parameter(registry: &mut Registry) -> Parameter {
        Parameter::Callback {
            arguments: T::callback_types(registry),
            optional: true,
        }
    }
}

impl NativeError for std::io::Error {
    fn into_error_result(self) -> Result<BridgeResult, Error> {
        crate::io_error::IoError::from(self).into_error_result()
    }
    fn failure(registry: &mut Registry) -> Failure {
        <crate::io_error::IoError as NativeError>::failure(registry)
    }
}

impl<T: NativeReturn<Success = T> + NativeType + 'static> NativeReturn for Vec<T> {
    type Success = Self;
    fn into_native_return(self) -> Result<BridgeResult, Error> {
        T::return_array(self)
    }
}
impl<T: NativeReturn<Success = T> + NativeType + 'static> NativeReturn for Option<T> {
    type Success = Self;
    fn into_native_return(self) -> Result<BridgeResult, Error> {
        T::return_optional(self)
    }
}
impl<T: NativeReturn<Success = T> + NativeType + 'static> NativeReturn for Box<T> {
    type Success = Self;
    fn into_native_return(self) -> Result<BridgeResult, Error> {
        (*self).into_native_return()
    }
    fn return_array(values: Vec<Self>) -> Result<BridgeResult, Error> {
        T::return_array(values.into_iter().map(|v| *v).collect())
    }
    fn return_optional(value: Option<Self>) -> Result<BridgeResult, Error> {
        T::return_optional(value.map(|v| *v))
    }
}
