//! Reads a piece of a program whole: a hash of what it says, and what it
//! mentions of the rest of its module.
//!
//! It goes over the serialized form, so nothing that the IR gains later can be
//! forgotten here.

use std::collections::{BTreeSet, HashMap};
use std::hash::Hasher;

use serde::ser::{self, Serialize};

use zirk_ir as ir;

/// What a piece of a program says, for comparing it with a later one.
pub type Hash = u64;

pub(crate) struct Scan<'a> {
    module: &'a ir::Module,
    places: &'a HashMap<&'a str, usize>,
    /// Everything read. A literal is here by its text: its number changes
    /// with the literals before it.
    bytes: Vec<u8>,
    /// The functions of the module that are named.
    pub(crate) functions: BTreeSet<usize>,
    /// The classes named by an operation, not as the type of a value.
    pub(crate) types: BTreeSet<u32>,
    pub(crate) strings: BTreeSet<u32>,
    number: Number,
}

/// What a number that is read stands for.
#[derive(Clone, Copy, PartialEq)]
enum Number {
    Itself,
    Class,
    Literal,
}

impl<'a> Scan<'a> {
    pub(crate) fn new(module: &'a ir::Module, places: &'a HashMap<&'a str, usize>) -> Self {
        Self {
            module,
            places,
            bytes: Vec::new(),
            functions: BTreeSet::new(),
            types: BTreeSet::new(),
            strings: BTreeSet::new(),
            number: Number::Itself,
        }
    }

    pub(crate) fn read(&mut self, value: &impl Serialize) {
        value
            .serialize(&mut *self)
            .expect("a program can always be read");
    }

    /// Everything of the module but its functions and its literals.
    pub(crate) fn read_tables(&mut self) {
        // A field that is added has to be put in one place or the other.
        let ir::Module {
            functions: _,
            strings: _,
            equality_functions: _,
            lifted_places: _,
            render_functions: _,
            native_raisers: _,
            generators: _,
            // It only says which functions are there.
            called_from_outside: _,
            // Rejected before code is generated.
            too_many_instances: _,
            linked_apart: _,
            // Read before this, to know which types are the same.
            origins: _,
            program_types,
            source_packages,
            requester,
            declared_permissions,
            observes_liveness,
            project_globals,
            closures,
            objects,
            contracts,
            values,
            enums,
            union_types,
            pointer_types,
            channel_types,
            mutex_types,
            weak_types,
            native_slice_types,
            native_slice_mut_types,
            dependent_types,
            pin_types,
            array_types,
            list_types,
            map_types,
            set_types,
            externs,
        } = self.module;
        self.read(&(source_packages, requester, observes_liveness));
        self.read(declared_permissions);
        self.read(program_types);
        self.read(&(project_globals, closures, objects, contracts, values));
        self.read(&(enums, union_types, pointer_types, channel_types));
        self.read(&(mutex_types, weak_types, native_slice_types));
        self.read(&(native_slice_mut_types, dependent_types, pin_types));
        self.read(&(array_types, list_types, map_types, set_types, externs));
    }

    fn place(&mut self, value: &(impl Serialize + ?Sized)) -> Result<(), Never> {
        let start = self.bytes.len();
        value.serialize(&mut *self)?;
        same_place(&mut self.bytes[start..]);
        Ok(())
    }

    pub(crate) fn hash(&self) -> Hash {
        hash_of(&self.bytes)
    }

    fn put(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    fn put_text(&mut self, text: &str) {
        self.put(&(text.len() as u64).to_le_bytes());
        self.put(text.as_bytes());
    }

    fn field(&mut self, name: &str, value: &(impl Serialize + ?Sized)) -> Result<(), Never> {
        if name == "span" {
            return self.place(value);
        }
        self.number = if name == "class" || name == "classes" || name.ends_with("class_id") {
            Number::Class
        } else {
            Number::Itself
        };
        value.serialize(&mut *self)?;
        self.number = Number::Itself;
        Ok(())
    }
}

/// Where a piece of code is in its file is only for a debugger, and it changes
/// with everything before it. What matters is the file, and whether it was
/// written there or the compiler made it.
fn same_place(bytes: &mut [u8]) {
    let (place, _) = bytes.as_chunks_mut::<4>();
    let [_, start, end] = place else {
        unreachable!("a place is a file and two offsets");
    };
    let empty = u32::from_le_bytes(*start) >= u32::from_le_bytes(*end);
    *start = u32::from(empty).to_le_bytes();
    *end = [0; 4];
}

pub(crate) fn hash_of(bytes: &[u8]) -> Hash {
    let mut hasher = std::hash::DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

/// Reading a value cannot fail; the trait asks for an error.
#[derive(Debug)]
pub(crate) struct Never(String);

impl std::fmt::Display for Never {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Never {}

impl ser::Error for Never {
    fn custom<T: std::fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

macro_rules! numbers {
    ($($name:ident: $type:ty),*) => {
        $(fn $name(self, value: $type) -> Result<(), Never> {
            self.put(&value.to_le_bytes());
            Ok(())
        })*
    };
}

impl ser::Serializer for &mut Scan<'_> {
    type Ok = ();
    type Error = Never;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    numbers! {
        serialize_i8: i8, serialize_i16: i16, serialize_i32: i32, serialize_i64: i64,
        serialize_i128: i128, serialize_u8: u8, serialize_u16: u16, serialize_u64: u64,
        serialize_u128: u128, serialize_f32: f32, serialize_f64: f64
    }

    fn serialize_u32(self, value: u32) -> Result<(), Never> {
        match self.number {
            Number::Literal => {
                self.strings.insert(value);
                let module = self.module;
                self.put_text(&module.strings[value as usize]);
                return Ok(());
            }
            Number::Class => {
                self.types.insert(value);
            }
            Number::Itself => {}
        }
        self.put(&value.to_le_bytes());
        Ok(())
    }

    fn serialize_bool(self, value: bool) -> Result<(), Never> {
        self.put(&[u8::from(value)]);
        Ok(())
    }

    fn serialize_char(self, value: char) -> Result<(), Never> {
        self.put(&u32::from(value).to_le_bytes());
        Ok(())
    }

    fn serialize_str(self, value: &str) -> Result<(), Never> {
        if let Some(&place) = self.places.get(value) {
            self.functions.insert(place);
        }
        self.put_text(value);
        Ok(())
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<(), Never> {
        self.put(&(value.len() as u64).to_le_bytes());
        self.put(value);
        Ok(())
    }

    fn serialize_none(self) -> Result<(), Never> {
        self.put(&[0]);
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), Never> {
        self.put(&[1]);
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), Never> {
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<(), Never> {
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
    ) -> Result<(), Never> {
        self.put(&index.to_le_bytes());
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<(), Never> {
        let outer = self.number;
        self.number = if name == "StringId" {
            Number::Literal
        } else {
            Number::Itself
        };
        value.serialize(&mut *self)?;
        self.number = outer;
        Ok(())
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        value: &T,
    ) -> Result<(), Never> {
        self.put(&index.to_le_bytes());
        let outer = std::mem::replace(&mut self.number, Number::Itself);
        value.serialize(&mut *self)?;
        self.number = outer;
        Ok(())
    }

    fn serialize_seq(self, length: Option<usize>) -> Result<Self, Never> {
        let length = length.expect("the IR only has lists whose length is known");
        self.put(&(length as u64).to_le_bytes());
        Ok(self)
    }

    fn serialize_tuple(self, _: usize) -> Result<Self, Never> {
        Ok(self)
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self, Never> {
        Ok(self)
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, Never> {
        self.put(&index.to_le_bytes());
        Ok(self)
    }

    fn serialize_map(self, length: Option<usize>) -> Result<Self, Never> {
        self.serialize_seq(length)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self, Never> {
        Ok(self)
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, Never> {
        self.put(&index.to_le_bytes());
        Ok(self)
    }

    fn is_human_readable(&self) -> bool {
        false
    }
}

macro_rules! elements {
    ($($trait:ident $method:ident),*) => {
        $(impl ser::$trait for &mut Scan<'_> {
            type Ok = ();
            type Error = Never;

            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Never> {
                value.serialize(&mut **self)
            }

            fn end(self) -> Result<(), Never> {
                Ok(())
            }
        })*
    };
}

elements! {
    SerializeSeq serialize_element,
    SerializeTuple serialize_element,
    SerializeTupleStruct serialize_field,
    SerializeTupleVariant serialize_field
}

impl ser::SerializeMap for &mut Scan<'_> {
    type Ok = ();
    type Error = Never;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Never> {
        key.serialize(&mut **self)
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Never> {
        value.serialize(&mut **self)
    }

    fn end(self) -> Result<(), Never> {
        Ok(())
    }
}

macro_rules! fields {
    ($($trait:ident),*) => {
        $(impl ser::$trait for &mut Scan<'_> {
            type Ok = ();
            type Error = Never;

            fn serialize_field<T: Serialize + ?Sized>(
                &mut self,
                name: &'static str,
                value: &T,
            ) -> Result<(), Never> {
                self.field(name, value)
            }

            fn skip_field(&mut self, _: &'static str) -> Result<(), Never> {
                self.put(&[0xff]);
                Ok(())
            }

            fn end(self) -> Result<(), Never> {
                Ok(())
            }
        })*
    };
}

fields!(SerializeStruct, SerializeStructVariant);
