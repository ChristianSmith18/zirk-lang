//! What the functions of a module share: the other functions, the literals and
//! the tables of its types.
//!
//! The whole module has all of it, written before any body. A [`Share`] of the
//! module only gets what its functions ask for: other shares define the rest,
//! under names that all of them agree on.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};

use inkwell::AddressSpace;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module as LlvmModule};
use inkwell::types::{BasicType, BasicTypeEnum};
use inkwell::values::{BasicValueEnum, FunctionValue, PointerValue};
use zirk_ir as ir;

use super::*;

/// The part of a module that one object defines.
pub(crate) struct Share<'a> {
    /// The name of the module. It tells what its shares define from what the
    /// other modules of the program do.
    pub(crate) name: &'a str,
    /// The place in the module of each function, by name.
    pub(crate) places: &'a HashMap<&'a str, usize>,
    /// The functions it defines.
    pub(crate) functions: &'a [usize],
    /// What each of them says, when they have [`crate::doors`].
    pub(crate) doors: Option<&'a [crate::scan::Hash]>,
    /// In the share that defines what is not a function: the classes whose
    /// descriptors it writes. It also has the entry of the program.
    pub(crate) shared: Option<&'a [u32]>,
}

/// The symbol of a function of `module` in its shares.
pub(crate) fn symbol(module: &str, function: &str) -> String {
    if zirk_ir::is_native_raiser(function) {
        // Its name holds ids of this module only.
        format!("{module}..{FUNCTION_PREFIX}{function}")
    } else {
        format!("{FUNCTION_PREFIX}{function}")
    }
}

fn type_name(share: &Share<'_>, id: u32) -> String {
    format!("{}..type.{id}", share.name)
}

/// What a function asked for while it was emitted.
#[derive(Default, Clone)]
pub(crate) struct Uses {
    pub(crate) functions: BTreeSet<usize>,
    pub(crate) types: BTreeSet<u32>,
    pub(crate) strings: BTreeSet<u32>,
}

/// The function of `module` whose name ends in `suffix`. A package prefixes
/// the names of its functions; of several, always the same one.
pub(crate) fn raiser<'a>(module: &'a ir::Module, suffix: &str) -> Option<&'a str> {
    module
        .functions
        .iter()
        .map(|function| function.name.as_str())
        .filter(|name| name.ends_with(suffix))
        .min_by_key(|name| (name.len(), *name))
}

pub(super) struct Tables<'ctx, 'a> {
    context: &'ctx Context,
    llvm: &'a LlvmModule<'ctx>,
    module: &'a ir::Module,
    share: Option<&'a Share<'a>>,
    functions: RefCell<HashMap<String, FunctionValue<'ctx>>>,
    strings: Vec<Cell<Option<PointerValue<'ctx>>>>,
    /// The `String` objects of the literals that have one.
    pub(super) literals: Vec<Cell<Option<PointerValue<'ctx>>>>,
    /// The type descriptor of each class, by layout id.
    descriptors: Vec<Cell<Option<PointerValue<'ctx>>>>,
    /// The capture-block descriptor of each closure layout, by layout id.
    closures: Vec<Cell<Option<PointerValue<'ctx>>>>,
    project_globals: RefCell<Vec<PointerValue<'ctx>>>,
    uses: RefCell<Uses>,
}

impl<'ctx, 'a> Tables<'ctx, 'a> {
    fn new(
        context: &'ctx Context,
        llvm: &'a LlvmModule<'ctx>,
        module: &'a ir::Module,
        share: Option<&'a Share<'a>>,
    ) -> Self {
        let none = |length| {
            std::iter::repeat_with(|| Cell::new(None))
                .take(length)
                .collect()
        };
        Self {
            context,
            llvm,
            module,
            share,
            functions: RefCell::default(),
            strings: none(module.strings.len()),
            literals: none(module.strings.len()),
            descriptors: none(module.objects.len()),
            closures: none(module.closures.len()),
            project_globals: RefCell::default(),
            uses: RefCell::default(),
        }
    }

    /// Those of the whole module, with its functions declared: a call can
    /// reference a function defined further down the file. The rest is for
    /// [`write_all`](Self::write_all).
    pub(super) fn for_module(
        context: &'ctx Context,
        llvm: &'a LlvmModule<'ctx>,
        module: &'a ir::Module,
    ) -> Self {
        let tables = Self::new(context, llvm, module, None);
        for function in &module.functions {
            tables.declare(function);
        }
        tables
    }

    /// Those of a share.
    pub(super) fn for_share(
        context: &'ctx Context,
        llvm: &'a LlvmModule<'ctx>,
        module: &'a ir::Module,
        share: &'a Share<'a>,
    ) -> Self {
        let tables = Self::new(context, llvm, module, Some(share));
        tables.write_project_globals();
        if share.shared.is_some() {
            super::write_package_collections(context, llvm, module);
        }
        tables
    }

    pub(super) fn write_all(&self) {
        for function in &self.module.externs {
            self.declare_extern(function);
        }
        for index in 0..self.strings.len() {
            self.string(ir::StringId(index as u32));
        }
        self.write_project_globals();
        super::write_package_collections(self.context, self.llvm, self.module);
        for index in 0..self.descriptors.len() {
            self.descriptor(index as u32);
        }
        for index in 0..self.closures.len() {
            self.closure_descriptor(index as u32);
        }
    }

    /// What was asked for since the last time.
    pub(super) fn take_uses(&self) -> Uses {
        self.uses.take()
    }

    fn declare(&self, function: &'a ir::Function) -> FunctionValue<'ctx> {
        let declared = declare_function(
            self.context,
            self.llvm,
            function,
            &self.module.closures,
            &self.module.values,
            &self.module.enums,
        );
        if zirk_ir::is_native_raiser(&function.name) {
            keep_out_of_line(self.context, declared);
            let value = declared.as_global_value();
            match self.share {
                Some(share) => value.set_name(&symbol(share.name, &function.name)),
                None => value.set_linkage(Linkage::Internal),
            }
        }
        self.functions
            .borrow_mut()
            .insert(function.name.clone(), declared);
        declared
    }

    /// `extern "C" fn` declarations (roadmap Phase 4e, design D7) are declared
    /// under their own real symbol name, and found as ordinary functions are:
    /// an extern call lowers through the same `Call` instruction.
    fn declare_extern(&self, function: &'a ir::ExternFn) -> FunctionValue<'ctx> {
        let declared = self.llvm.get_function(&function.name).unwrap_or_else(|| {
            declare_extern_fn(
                self.context,
                self.llvm,
                function,
                &self.module.closures,
                &self.module.values,
                &self.module.enums,
            )
        });
        self.functions
            .borrow_mut()
            .insert(function.name.clone(), declared);
        declared
    }

    pub(super) fn find_function(&self, name: &str) -> Option<FunctionValue<'ctx>> {
        let place = self.share.and_then(|share| share.places.get(name));
        if let Some(&place) = place {
            self.uses.borrow_mut().functions.insert(place);
        }
        let declared = self.functions.borrow().get(name).copied();
        if declared.is_some() || self.share.is_none() {
            return declared;
        }
        // An extern function hides one of the module with its name.
        let mut externs = self.module.externs.iter();
        match (externs.rfind(|function| function.name == name), place) {
            (Some(function), _) => Some(self.declare_extern(function)),
            (None, Some(&place)) => Some(self.declare(&self.module.functions[place])),
            (None, None) => None,
        }
    }

    pub(super) fn function(&self, name: &str) -> FunctionValue<'ctx> {
        self.find_function(name)
            .unwrap_or_else(|| panic!("`{name}` has no LLVM declaration"))
    }

    /// The text of a literal, a private constant. The runtime turns it into a
    /// `String`, whose layout stays opaque here (ADR-005).
    ///
    /// It is built directly rather than with `build_global_string_ptr` because
    /// that helper needs the builder positioned inside a block.
    ///
    /// No trailing null byte: the length travels as an explicit argument, and
    /// a Zirk string may legitimately contain a null.
    pub(super) fn string(&self, id: ir::StringId) -> PointerValue<'ctx> {
        let index = id.0 as usize;
        self.uses.borrow_mut().strings.insert(id.0);
        if let Some(known) = self.strings[index].get() {
            return known;
        }
        let text = self.module.strings[index].as_bytes();
        let bytes = self.context.const_string(text, false);
        // Named by what it has: its number depends on the rest of the program,
        // and an object that is kept has the one it was written with.
        let name = format!("zk.str.{:016x}", hash_of(text));
        let global = self.llvm.add_global(bytes.get_type(), None, &name);
        global.set_initializer(&bytes);
        global.set_constant(true);
        global.set_linkage(Linkage::Private);
        let pointer = global.as_pointer_value();
        self.strings[index].set(Some(pointer));
        pointer
    }

    /// Application state cells are shared by every source function of the
    /// module. The runtime root registry keeps each allocated cell alive for
    /// the process lifetime; these globals hold their handles.
    fn write_project_globals(&self) {
        let pointer = self.context.ptr_type(AddressSpace::default());
        let globals = (0..self.module.project_globals.len()).map(|index| {
            let own = format!("zk.project.global.{index}");
            let name = match self.share {
                Some(share) => format!("{}..{own}", share.name),
                None => own,
            };
            let global = self.llvm.add_global(pointer, None, &name);
            if self.share.is_none_or(|share| share.shared.is_some()) {
                global.set_initializer(&pointer.const_null());
            }
            if self.share.is_none() {
                global.set_linkage(Linkage::Private);
            }
            global.as_pointer_value()
        });
        self.project_globals.replace(globals.collect());
    }

    pub(super) fn project_global(&self, index: u32) -> PointerValue<'ctx> {
        self.project_globals.borrow()[index as usize]
    }

    pub(super) fn descriptor(&self, id: u32) -> PointerValue<'ctx> {
        self.uses.borrow_mut().types.insert(id);
        let known = &self.descriptors[id as usize];
        let pointer = known.get().unwrap_or_else(|| match self.share {
            Some(share) => self
                .llvm
                .add_global(self.context.i8_type(), None, &type_name(share, id))
                .as_pointer_value(),
            None => self.write_descriptor(id),
        });
        known.set(Some(pointer));
        pointer
    }

    /// One descriptor per class: its method table, in index order. A subclass's
    /// starts with its base's entries, so a method's slot is the same whoever
    /// is looking — which is what makes an indirect call one load and one jump.
    pub(super) fn write_descriptor(&self, id: u32) -> PointerValue<'ctx> {
        let (context, llvm, module) = (self.context, self.llvm, self.module);
        let layout = &module.objects[id as usize];
        let ptr = context.ptr_type(AddressSpace::default());

        let entries_of = |symbols: &[String]| -> Vec<PointerValue> {
            symbols
                .iter()
                .map(|symbol| self.function(symbol).as_global_value().as_pointer_value())
                .collect()
        };
        let table_of_entries = |entries: &[_], name: &str| {
            let array = ptr.const_array(entries);
            let global = llvm.add_global(array.get_type(), None, name);
            global.set_initializer(&array);
            global.set_constant(true);
            global.set_linkage(Linkage::Private);
            global.as_pointer_value()
        };

        let table_of =
            |symbols: &[String], name: &str| table_of_entries(&entries_of(symbols), name);

        let methods = table_of(&layout.methods, &format!("zk.vtable.{}", layout.name));

        // The descriptor is the method table, how many ancestor ids
        // follow (itself included) and each one — what a checked cast
        // searches (roadmap task 11.6) — then how many contracts follow
        // and one (id, table) pair each. The runtime searches both
        // lists linearly; the shape is fixed between the two and
        // nothing else reads it.
        let word = context.i64_type();
        let mut fields: Vec<BasicValueEnum> = vec![
            methods.into(),
            word.const_int(layout.ancestors.len() as u64, false).into(),
        ];
        for &ancestor in &layout.ancestors {
            fields.push(
                word.const_int(u64::from(module.program_class(ancestor)), false)
                    .into(),
            );
        }
        let tables = layout.contracts.len() + layout.abstracts.len();
        fields.push(word.const_int(tables as u64, false).into());
        for table in &layout.contracts {
            let symbol = format!("zk.itable.{}.{}", layout.name, table.contract);
            fields.push(
                word.const_int(u64::from(module.program_contract(table.contract)), false)
                    .into(),
            );
            let mut dispatch = table.methods.clone();
            dispatch.extend(table.specializations.iter().cloned());
            fields.push(table_of(&dispatch, &symbol).into());
        }

        // The abstract classes it adopts follow in the same list, under
        // ids of their own: the methods, then the offset of each field.
        let struct_type = object_struct(
            context,
            layout,
            &module.closures,
            &module.values,
            &module.enums,
        );
        for table in &layout.abstracts {
            let mut entries = entries_of(&table.methods);
            entries.extend(table.fields.iter().map(|&index| {
                const_field_offset(context, struct_type, &[index + OBJECT_HEADER_FIELDS])
                    .const_to_pointer(ptr)
            }));
            let symbol = format!("zk.abstract.{}.{}", layout.name, table.class);
            fields.push(
                word.const_int(abstract_table_id(module.program_class(table.class)), false)
                    .into(),
            );
            fields.push(table_of_entries(&entries, &symbol).into());
        }

        // Appended after the contract tables (`fase-4e-colector-mark-sweep`,
        // design D6): how many collector-managed reference fields this
        // class's objects carry, and each one's byte offset. Nothing but
        // the collector's own mark phase reads past the contract
        // section, so this is purely additive — every existing reader
        // above (`zirk_rt_contract_table`, `zirk_rt_check_cast`,
        // `zirk_rt_is_instance`) still stops exactly where it always did.
        let mut gc_paths: Vec<Vec<u32>> = Vec::new();
        for (index, field) in layout.fields.iter().enumerate() {
            if field.ty.is_managed_reference(module) && direct_union_type(field.ty).is_none() {
                let mut prefix = vec![index as u32 + OBJECT_HEADER_FIELDS];
                if is_nullable_pointer(field.ty) {
                    gc_paths.push(prefix);
                } else {
                    gc_reference_paths(module, field.ty, &mut prefix, &mut gc_paths);
                }
            }
        }
        fields.push(word.const_int(gc_paths.len() as u64, false).into());
        for path in &gc_paths {
            fields.push(const_field_offset(context, struct_type, path).into());
        }

        // Name every declared instance field in the class descriptor so
        // the open `Object` view can use the same dynamic property API
        // for class fields and sidecar properties. Each field record is:
        // key pointer, key byte length, byte offset, byte size, Dynamic
        // tag, reference-offset count, then offsets relative to the
        // field payload. The collector still uses the compact aggregate
        // reference list above; these per-field paths let a dynamically
        // read field preserve its references when boxed as `Dynamic`.
        fields.push(word.const_int(layout.fields.len() as u64, false).into());
        let mut union_fields = Vec::new();
        for (field_index, field) in layout.fields.iter().enumerate() {
            // The name in JSON, when it is another one, follows the field's.
            let json_name = field.json_name.as_deref().unwrap_or_default();
            let key = [field.name.as_str(), json_name].concat();
            let key_bytes = context.const_string(key.as_bytes(), false);
            let key_global = llvm.add_global(
                key_bytes.get_type(),
                None,
                &format!("zk.field.{}.{}", layout.name, field_index),
            );
            key_global.set_initializer(&key_bytes);
            key_global.set_constant(true);
            key_global.set_linkage(Linkage::Private);

            let field_type = llvm_type_in(
                context,
                field.ty,
                &module.closures,
                &module.values,
                &module.enums,
            )
            .expect("class instance fields have sized LLVM types");
            let field_path = vec![field_index as u32 + OBJECT_HEADER_FIELDS];
            let field_offset = const_field_offset(context, struct_type, &field_path);
            // Relative to the field's value, as a program holds it. For a
            // nullable pointer that is not how the object keeps it, which
            // `NULLABLE_POINTER_FIELD_BIT` tells the runtime.
            let reference_offsets: Vec<_> = if is_nullable_pointer(field.ty) {
                gc_reference_paths_of(module, field.ty)
                    .iter()
                    .map(|path| const_field_offset(context, field_type.into_struct_type(), path))
                    .collect()
            } else {
                let mut paths = Vec::new();
                gc_reference_paths(module, field.ty, &mut field_path.clone(), &mut paths);
                paths
                    .iter()
                    .map(|path| {
                        const_field_offset(context, struct_type, path).const_sub(field_offset)
                    })
                    .collect()
            };

            fields.push(key_global.as_pointer_value().into());
            fields.push(
                word.const_int(
                    field.name.len() as u64
                        | (json_name.len() as u64) << zirk_runtime_core::display::JSON_NAME_SHIFT,
                    false,
                )
                .into(),
            );
            fields.push(field_offset.into());
            fields.push(
                field_type
                    .size_of()
                    .expect("class instance fields are sized")
                    .into(),
            );
            let tag = if field.is_concealed() {
                zirk_runtime_core::display::CONCEALED_FIELD_TAG
            } else if field.ty == ir::IrType::Dynamic {
                zirk_runtime_core::display::DYNAMIC_FIELD_TAG
            } else {
                (field.ty.dynamic_tag()).map_or(0, |tag| module.program_tag(tag))
            };
            let unlisted = if field.unlisted {
                zirk_runtime_core::display::UNLISTED_FIELD_BIT
            } else {
                0
            };
            let nullable_pointer = if is_nullable_pointer(field.ty) {
                zirk_runtime_core::display::NULLABLE_POINTER_FIELD_BIT
            } else {
                0
            };
            fields.push(
                word.const_int(u64::from(tag) | unlisted | nullable_pointer, false)
                    .into(),
            );
            fields.push(word.const_int(reference_offsets.len() as u64, false).into());
            for offset in reference_offsets {
                fields.push(offset.into());
            }

            union_fields.extend(union_field_records(
                context,
                llvm,
                module,
                field.ty,
                field_offset,
            ));
        }

        // Tag-aware union field roots follow the ordinary field metadata.
        // Each record stores the active value offset, its static union
        // descriptor, and either the nullable `present` offset or the
        // non-nullable sentinel.
        fields.push(word.const_int(union_fields.len() as u64, false).into());
        for (value_offset, union_descriptor, present_offset) in union_fields {
            fields.push(value_offset.into());
            fields.push(union_descriptor.into());
            fields.push(present_offset.into());
        }

        let descriptor = context.const_struct(&fields, false);
        let shared = self.share.map(|share| type_name(share, id));
        let name = shared.unwrap_or_else(|| format!("zk.type.{}", layout.name));
        let global = llvm.add_global(descriptor.get_type(), None, &name);
        global.set_initializer(&descriptor);
        global.set_constant(true);
        if self.share.is_none() {
            global.set_linkage(Linkage::Private);
        }
        global.as_pointer_value()
    }

    /// One descriptor per closure layout.  It mirrors a class descriptor's
    /// shape at the tail (`word0` is ignored, `ancestor_count`/`contract_count`
    /// are zero, then the GC field count and offsets) so `zirk_rt_clone` and
    /// the collector can both walk the captured managed references.  `word0`
    /// points back at the descriptor itself so `clone_recursive` copies a
    /// non-null descriptor into the new block and continues the traversal.
    pub(super) fn closure_descriptor(&self, id: u32) -> PointerValue<'ctx> {
        let index = id as usize;
        if let Some(known) = self.closures[index].get() {
            return known;
        }
        let (context, llvm, module) = (self.context, self.llvm, self.module);
        let layout = &module.closures[index];
        let word = context.i64_type();
        let ptr = context.ptr_type(AddressSpace::default());
        let pointer = {
            // Build the payload struct exactly as `MakeCallable`/`CallCallable`
            // do, so the GC-offset table and the live stores agree on every
            // field's position (including alignment padding).
            let payload_types: Vec<BasicTypeEnum> = layout
                .captures
                .iter()
                .map(|&ty| {
                    llvm_type_in(context, ty, &module.closures, &module.values, &module.enums)
                        .expect("a capture has an LLVM representation")
                })
                .collect();
            let payload_struct = context.struct_type(&payload_types, false);

            let mut gc_paths: Vec<Vec<u32>> = Vec::new();
            let mut union_fields = Vec::new();
            for (capture_index, capture) in layout.captures.iter().enumerate() {
                let capture_offset =
                    const_field_offset(context, payload_struct, &[capture_index as u32])
                        .const_add(word.const_int(CAPTURE_BLOCK_HEADER_BYTES as u64, false));
                union_fields.extend(union_field_records(
                    context,
                    llvm,
                    module,
                    *capture,
                    capture_offset,
                ));
                if capture.is_managed_reference(module) {
                    let mut prefix = vec![capture_index as u32];
                    gc_reference_paths(module, *capture, &mut prefix, &mut gc_paths);
                }
            }

            let gc_offsets: Vec<BasicValueEnum> = gc_paths
                .iter()
                .map(|path| {
                    let field_offset = const_field_offset(context, payload_struct, path);
                    let header = context
                        .i64_type()
                        .const_int(CAPTURE_BLOCK_HEADER_BYTES as u64, false);
                    field_offset.const_add(header).into()
                })
                .collect();

            let mut fields: Vec<BasicValueEnum> = vec![
                ptr.const_null().into(),
                word.const_int(0, false).into(),
                word.const_int(0, false).into(),
                word.const_int(gc_offsets.len() as u64, false).into(),
            ];
            fields.extend(gc_offsets);
            // Closure capture blocks share the class-descriptor tail consumed
            // by the collector: zero declared-field metadata followed by
            // tag-aware roots for captured union values.
            fields.push(word.const_int(0, false).into());
            fields.push(word.const_int(union_fields.len() as u64, false).into());
            for (value_offset, union_descriptor, present_offset) in union_fields {
                fields.push(value_offset.into());
                fields.push(union_descriptor.into());
                fields.push(present_offset.into());
            }

            let placeholder = context.const_struct(&fields, false);
            let global = llvm.add_global(
                placeholder.get_type(),
                None,
                &format!("zk.closure.type.{index}"),
            );
            global.set_constant(true);
            global.set_linkage(Linkage::Private);

            fields[0] = global.as_pointer_value().into();
            global.set_initializer(&context.const_struct(&fields, false));

            global.as_pointer_value()
        };
        self.closures[index].set(Some(pointer));
        pointer
    }
}
