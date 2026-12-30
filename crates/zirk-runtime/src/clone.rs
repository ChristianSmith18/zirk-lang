//! Deep clone graph traversal (roadmap Phase 4e, `fase-4e-clone`, design D2).
//!
//! `zirk_rt_clone` is the sole generated-code-facing entry point codegen
//! calls for every `.clone()` this compiler derives automatically
//! (`crates/zirk-ir/src/ir.rs`'s `InstKind::Clone`, whose own doc comment
//! explains why the whole recursive walk lives here — in one generic,
//! descriptor-driven Rust function — rather than being unrolled across
//! several IR instructions the way this change's own design doc first
//! sketched it).
//!
//! The traversal reuses [`crate::collector::gc_field_offsets`] — the exact
//! same per-class byte-offset table `collector::mark_object` already reads
//! from each object's own header — as its own field-walk driver, so an
//! object's reference-typed fields are found identically whether the
//! collector is tracing it or `Clone` is copying it. The checker only ever
//! accepts `.clone()`/`T from Clone` for a `class` whose entire declared
//! field graph is itself `Clone` (`zirk-sema`'s own `Checker::class_is_clone`,
//! design D1) — every object [`zirk_rt_clone`] can actually reach through
//! [`crate::collector::gc_field_offsets`] starting from such a root is
//! therefore guaranteed, by that compile-time check, to itself be an
//! ordinary `Clone`-derived class object: never a `Resource`, a `Pointer<T>`
//! (a raw, non-managed value — never a [`crate::collector::gc_field_offsets`]
//! entry to begin with), a `Weak<T>` WeakCell, or a contract-typed
//! reference.
//!
//! An `Array`, `List` or `Map` is cloned through the same walk, so one memo
//! covers all it holds. Their copies are built by their own modules. Map keys
//! and set elements are not walked: class instances among them are matched by
//! identity and stay shared, and text is held by copy.
//!
//! # Memoization and cycle safety (design D2)
//!
//! [`zirk_rt_clone`] owns one `HashMap<usize, *mut c_void>` — source address
//! to its own already-cloned copy — scoped to that one top-level call.
//! [`clone_recursive`] looks a source address up in it before doing
//! anything else; a hit (a field that aliases an object already cloned
//! earlier in this same call, *or* a field reaching back to an ancestor
//! still being built) returns the existing mapping instead of allocating
//! again or recursing further. The mapping for a freshly allocated object
//! is recorded *before* its own fields are populated (`design`'s own
//! ordering requirement) — this is what makes a cycle terminate: a field
//! that points back at an ancestor already has a recorded mapping by the
//! time the recursive call reaches it.
//!
//! # Collector safety (design D3, `zirk-object-memory`'s own "Deep-clone
//! traversal state is collector-safe for its whole duration" requirement)
//!
//! The destination of the source object is held in a shadow-stack frame of the
//! calling thread or task for the whole call, so whichever thread collects
//! finds it. Every later destination is stored into a field reachable from it
//! before the next allocation, and a field not yet rewritten still refers to
//! the source graph, which the caller roots.

use std::collections::HashMap;
use std::ffi::c_void;

/// The deep-clone-graph traversal (roadmap Phase 4e, `fase-4e-clone`,
/// design D2): allocates a fresh, independent copy of the whole reference
/// graph reachable from `source`, preserving internal sharing (two fields
/// that alias in the source alias the one new clone in the result, never
/// the source itself and never two unrelated copies) and cycles (a field
/// reaching back to an ancestor already being cloned in this same call
/// reuses that ancestor's in-progress mapping instead of recursing
/// forever).
///
/// # Safety
///
/// `source` must be a live, rooted object this compiler allocated: an instance
/// of a `Clone` class, or an `Array`, `List` or `Map` whose elements and values
/// the checker accepted as `Clone`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_clone(source: *mut c_void) -> *mut c_void {
    if source.is_null() {
        return std::ptr::null_mut();
    }
    let mut memo: HashMap<usize, *mut c_void> = HashMap::new();
    let mut result = unsafe { shallow_clone(source, &mut memo) };
    let mut roots = [(&raw mut result).cast::<c_void>()];
    unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), roots.len() as i64) };

    // Every object here is a copy whose references still name originals. The
    // originals stay reachable through the caller, and each new copy is stored
    // into a reachable one before the next allocation.
    let mut pending = vec![result];
    while let Some(destination) = pending.pop() {
        let mut clone_field = |destination_field: *mut *mut c_void| {
            let child_source = unsafe { *destination_field };
            if child_source.is_null() {
                return;
            }
            if let Some(&known) = memo.get(&(child_source as usize)) {
                unsafe { *destination_field = known };
                return;
            }
            let child_destination = unsafe { shallow_clone(child_source, &mut memo) };
            unsafe { *destination_field = child_destination };
            // A string copy is complete: its one reference is to the text it
            // shares, which must not be cloned in turn. A set keeps its
            // elements, which are matched by identity or held by copy.
            let descriptor = unsafe { crate::collector::object_descriptor(child_destination) };
            let is_leaf = descriptor == crate::collector::string_descriptor()
                || descriptor == crate::set::set_descriptor();
            if child_destination != child_source && !is_leaf {
                if pending.try_reserve(1).is_err() {
                    crate::failure::zirk_rt_allocation_failed();
                }
                pending.push(child_destination);
            }
        };
        unsafe { visit_references(destination, &mut clone_field) };
    }

    crate::collector::zirk_rt_pop_frame();
    result
}

/// Calls `visit` with the address of each reference in a copy that must be
/// replaced by a copy of what it names. Map keys and set elements are not
/// among them.
unsafe fn visit_references(object: *mut c_void, visit: &mut dyn FnMut(*mut *mut c_void)) {
    let descriptor = unsafe { crate::collector::object_descriptor(object) };
    if descriptor == crate::set::set_descriptor()
        || descriptor == crate::collector::string_descriptor()
    {
        return;
    }
    if descriptor == crate::map::map_descriptor() {
        unsafe { crate::map::value_slots(object, visit) };
        return;
    }
    if descriptor == crate::list::list_descriptor() {
        // The elements live in the buffer, which is part of this list.
        let buffer = unsafe { crate::list::buffer(object) };
        if !buffer.is_null() {
            unsafe { visit_offsets(buffer, visit) };
            for root in unsafe { crate::list::union_roots(object) } {
                crate::collector::visit_union_references(&root, visit);
            }
        }
        return;
    }
    unsafe { visit_offsets(object, visit) };
    // A union field names its references through its active tag.
    for root in unsafe { crate::collector::object_union_roots(object, descriptor as *const c_void) }
    {
        crate::collector::visit_union_references(&root, visit);
    }
    for root in unsafe { crate::array::union_roots(object, descriptor) } {
        crate::collector::visit_union_references(&root, visit);
    }
}

unsafe fn visit_offsets(object: *mut c_void, visit: &mut dyn FnMut(*mut *mut c_void)) {
    let descriptor = unsafe { crate::collector::object_descriptor(object) };
    let offsets = unsafe { crate::collector::gc_field_offsets(descriptor as *const c_void) };
    for &offset in offsets {
        visit((object as usize + offset) as *mut *mut c_void);
    }
}

/// Where an object's fields start. Only they are copied byte for byte from
/// `source`; the allocator already wrote the header of the copy, but for its
/// descriptor.
const FIELD_REGION_START: usize = crate::collector::HEADER_BYTES;

/// Copies one node and records it before any child is queued. Graph traversal
/// itself is iterative in [`zirk_rt_clone`].
unsafe fn shallow_clone(
    source: *mut c_void,
    memo: &mut HashMap<usize, *mut c_void>,
) -> *mut c_void {
    if let Some(&existing) = memo.get(&(source as usize)) {
        return existing;
    }

    let size = unsafe { crate::collector::object_size(source) };
    let descriptor = unsafe { crate::collector::object_descriptor(source) };

    // A `String` can be modified through an indexed write, so a clone needs a
    // handle of its own. It is not copied byte for byte: its `bytes` pointer
    // may point into the source object. `Char` shares the representation and
    // gets the same treatment.
    if descriptor == crate::collector::string_descriptor() {
        let copy = unsafe { crate::string::zirk_str_clone(source) };
        memo.insert(source as usize, copy);
        return copy;
    }

    // A list owns its buffer and layout tables, and a map or set its table, so
    // none of them is a byte copy.
    let collection = if descriptor == crate::list::list_descriptor() {
        Some(unsafe { crate::list::duplicate(source) })
    } else if descriptor == crate::map::map_descriptor() {
        Some(unsafe { crate::map::duplicate(source) })
    } else if descriptor == crate::set::set_descriptor() {
        Some(unsafe { crate::set::duplicate(source) })
    } else {
        None
    };
    if let Some(copy) = collection {
        memo.insert(source as usize, copy);
        return copy;
    }

    // What holds something outside the heap, or is known to the collector by
    // its address, has no copy.
    if crate::collector::is_uncopyable(descriptor) {
        crate::failure::zirk_rt_clone_unsupported();
    }

    // `align` is never read back from a live object (design D1 of
    // `fase-4e-colector-mark-sweep`: only `size` is in the header) and
    // `crate::collector::allocation_align` substitutes its own fixed
    // constant for anything at or under it regardless — any value not
    // wider than that constant is equivalent here.
    let dest = unsafe { crate::memory::zirk_rt_alloc(size, std::mem::size_of::<usize>()) };

    // The descriptor must be valid before the next allocation:
    // `crate::collector::mark_object` reads it for every object it reaches.
    let descriptor = crate::collector::copy_descriptor(descriptor.cast()).cast();
    unsafe { crate::collector::set_descriptor(dest, descriptor) };

    if size > FIELD_REGION_START {
        unsafe {
            std::ptr::copy_nonoverlapping(
                (source as *const u8).add(FIELD_REGION_START),
                (dest as *mut u8).add(FIELD_REGION_START),
                size - FIELD_REGION_START,
            );
        }
    }

    // Recorded before recursing into any field, which is what makes a cycle
    // terminate.
    memo.insert(source as usize, dest);
    dest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector;
    use crate::collector::{zirk_rt_pop_frame, zirk_rt_push_frame};

    /// Collector test state is process-global (the heap list and totals moved
    /// process-wide with `ADR-019`), so this module's synthetic-object tests
    /// serialize against the *same* mutex `collector`'s own tests use.
    fn reset_state() -> std::sync::MutexGuard<'static, ()> {
        let guard = collector::test_support::test_guard();
        collector::reset_state_for_tests();
        guard
    }

    /// Builds a synthetic object with `field_count` pointer-sized fields
    /// (all initially null), registered with the collector exactly like a
    /// real allocation, whose descriptor's `gc_field_offsets` names every
    /// one of those fields as a managed reference — mirrors
    /// `collector.rs`'s own `descriptor_with_fields`/`synthetic_object` test
    /// helpers.
    unsafe fn synthetic_clonable_object(
        descriptor: *const c_void,
        field_count: usize,
    ) -> *mut c_void {
        unsafe { collector::synthetic_object_for_tests(descriptor, field_count * 8) }
    }

    #[test]
    fn what_holds_something_outside_the_heap_has_no_copy() {
        for descriptor in [
            crate::channel::channel_descriptor(),
            crate::deque::deque_descriptor(),
            crate::priority_queue::priority_queue_descriptor(),
            crate::object::object_descriptor(),
            crate::object::dynamic_value_descriptor(),
        ] {
            assert!(collector::is_uncopyable(descriptor));
        }
        assert!(!collector::is_uncopyable(collector::string_descriptor()));
    }

    #[test]
    fn cloning_a_leaf_object_produces_a_new_independent_address() {
        let _guard = reset_state();
        let descriptor = collector::descriptor_with_fields_for_tests(&[]);
        unsafe {
            let source = synthetic_clonable_object(descriptor.as_ptr() as *const c_void, 0);
            let cloned = zirk_rt_clone(source);
            assert_ne!(source, cloned, "a clone must have new identity");
            assert_eq!(
                collector::object_descriptor(cloned),
                collector::object_descriptor(source),
                "a clone keeps the source's own class descriptor"
            );
        }
    }

    #[test]
    fn cloning_preserves_a_shared_child_as_one_new_shared_clone() {
        let _guard = reset_state();
        // `Parent { left: Child; right: Child; }`, `left is right` before
        // cloning — the spec's own named invariant
        // (`zirk-memory-safety`'s "Deep clone contract").
        let child_descriptor = collector::descriptor_with_fields_for_tests(&[]);
        let parent_descriptor = collector::descriptor_with_fields_for_tests(&[
            crate::collector::HEADER_BYTES,
            crate::collector::HEADER_BYTES + 8,
        ]);
        unsafe {
            let child = synthetic_clonable_object(child_descriptor.as_ptr() as *const c_void, 0);
            let parent = synthetic_clonable_object(parent_descriptor.as_ptr() as *const c_void, 2);
            let left_field = (parent as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void;
            let right_field =
                (parent as usize + crate::collector::HEADER_BYTES + 8) as *mut *mut c_void;
            *left_field = child;
            *right_field = child;

            let cloned_parent = zirk_rt_clone(parent);
            let cloned_left =
                *((cloned_parent as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void);
            let cloned_right = *((cloned_parent as usize + crate::collector::HEADER_BYTES + 8)
                as *mut *mut c_void);

            assert_eq!(
                cloned_left, cloned_right,
                "b.left is b.right must hold after cloning"
            );
            assert_ne!(
                cloned_left, child,
                "b.left is a.left must not hold after cloning"
            );
        }
    }

    #[test]
    fn cloning_a_self_referential_cycle_terminates_and_stays_within_the_new_graph() {
        let _guard = reset_state();
        // `Node { next: Node; }`, `node.next is node` (a one-node cycle).
        let node_descriptor =
            collector::descriptor_with_fields_for_tests(&[crate::collector::HEADER_BYTES]);
        unsafe {
            let node = synthetic_clonable_object(node_descriptor.as_ptr() as *const c_void, 1);
            let next_field = (node as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void;
            *next_field = node;

            let cloned = zirk_rt_clone(node);
            let cloned_next =
                *((cloned as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void);

            assert_eq!(
                cloned, cloned_next,
                "the cloned cycle must point within the new graph"
            );
            assert_ne!(
                cloned_next, node,
                "the cloned cycle must never point back into the source graph"
            );
        }
    }

    #[test]
    fn cloning_a_deep_chain_uses_the_iterative_worklist() {
        let _guard = reset_state();
        const DEPTH: usize = 12_000;
        let descriptor =
            collector::descriptor_with_fields_for_tests(&[crate::collector::HEADER_BYTES]);
        unsafe {
            let mut source = Vec::with_capacity(DEPTH);
            for _ in 0..DEPTH {
                source.push(synthetic_clonable_object(descriptor.as_ptr().cast(), 1));
            }
            for pair in source.windows(2) {
                *((pair[0] as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void) =
                    pair[1];
            }
            let mut root = source[0];
            let mut roots = [&mut root as *mut *mut c_void as *mut c_void];
            collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1);
            let mut cloned = zirk_rt_clone(root);
            let mut count = 0;
            while !cloned.is_null() {
                count += 1;
                cloned = *((cloned as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void);
            }
            collector::zirk_rt_pop_frame();
            assert_eq!(count, DEPTH);
        }
    }

    #[test]
    fn a_collection_triggered_mid_clone_does_not_reclaim_a_partially_built_clone() {
        let _guard = reset_state();
        collector::set_threshold_for_tests(1);

        // A short chain deep enough that cloning it crosses a
        // one-byte threshold partway through, forcing
        // `crate::memory::zirk_rt_alloc`'s own cooperative collection to run
        // while `zirk_rt_clone` is still recursing.
        let leaf_descriptor = collector::descriptor_with_fields_for_tests(&[]);
        let chain_descriptor =
            collector::descriptor_with_fields_for_tests(&[crate::collector::HEADER_BYTES]);
        unsafe {
            let leaf = synthetic_clonable_object(leaf_descriptor.as_ptr() as *const c_void, 0);
            let middle = synthetic_clonable_object(chain_descriptor.as_ptr() as *const c_void, 1);
            *((middle as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void) = leaf;
            let mut head_slot =
                synthetic_clonable_object(chain_descriptor.as_ptr() as *const c_void, 1);
            *((head_slot as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void) = middle;

            // A real compiled program keeps a `.clone()` call's own receiver
            // rooted through an ordinary shadow-stack slot for the whole
            // call (`fase-4e-colector-mark-sweep` design D4's unconditional
            // synthetic-slot spill) — a genuine, load-bearing precondition
            // this synthetic test must reproduce by hand, not an
            // implementation detail to skip: without it, `head`/`middle`/
            // `leaf` (the *source* chain `zirk_rt_clone` still needs to
            // read from as it walks) would themselves be reclaimed by the
            // very collection this test forces, which would test nothing
            // about the destination chain at all.
            let mut roots: [*mut c_void; 1] = [(&mut head_slot as *mut *mut c_void).cast()];
            zirk_rt_push_frame(roots.as_mut_ptr(), 1);

            let cloned_head = zirk_rt_clone(head_slot);

            zirk_rt_pop_frame();

            let cloned_middle =
                *((cloned_head as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void);
            assert!(!cloned_middle.is_null(), "the cloned chain must be intact");
            let cloned_leaf =
                *((cloned_middle as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void);
            assert!(
                !cloned_leaf.is_null(),
                "the cloned chain's leaf must survive a collection triggered mid-clone"
            );
        }
    }

    unsafe fn text(handle: *mut c_void) -> String {
        unsafe { crate::string::borrow(handle) }
            .map(|string| unsafe { string.as_str() })
            .unwrap_or("")
            .to_string()
    }

    #[test]
    fn a_cloned_string_field_has_its_own_modifiable_content() {
        let _guard = reset_state();
        let class_descriptor = collector::descriptor_with_fields_for_tests(&[
            crate::collector::HEADER_BYTES,
            crate::collector::HEADER_BYTES + 8,
        ]);
        unsafe {
            let mut object =
                synthetic_clonable_object(class_descriptor.as_ptr() as *const c_void, 2);
            let mut roots = [(&raw mut object).cast::<c_void>()];
            zirk_rt_push_frame(roots.as_mut_ptr(), 1);
            let left = (object as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void;
            let right = (object as usize + crate::collector::HEADER_BYTES + 8) as *mut *mut c_void;
            *left = crate::string::alloc_owned("adjunto");
            *right = *left;

            let mut cloned = zirk_rt_clone(object);
            let mut cloned_roots = [(&raw mut cloned).cast::<c_void>()];
            zirk_rt_push_frame(cloned_roots.as_mut_ptr(), 1);
            let cloned_left =
                *((cloned as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void);
            let cloned_right =
                *((cloned as usize + crate::collector::HEADER_BYTES + 8) as *mut *mut c_void);
            assert_ne!(cloned_left, *left, "the clone has its own handle");
            assert_eq!(cloned_left, cloned_right, "aliases stay aliases");

            let mut piece = crate::string::alloc_owned("X");
            let mut piece_roots = [(&raw mut piece).cast::<c_void>()];
            zirk_rt_push_frame(piece_roots.as_mut_ptr(), 1);
            crate::string::zirk_str_set(*left, 0, 1, piece);
            assert_eq!(text(*left), "Xdjunto");
            assert_eq!(text(cloned_left), "adjunto");
            crate::string::zirk_str_set(cloned_left, 1, 1, piece);
            assert_eq!(text(cloned_left), "aXjunto");
            assert_eq!(text(*left), "Xdjunto");

            zirk_rt_pop_frame();
            zirk_rt_pop_frame();
            zirk_rt_pop_frame();
        }
    }

    #[test]
    fn a_clone_of_a_buffered_string_keeps_the_buffer_alive() {
        let _guard = reset_state();
        unsafe {
            let mut slots = [std::ptr::null_mut::<c_void>(); 4];
            let base = slots.as_mut_ptr();
            let mut roots: Vec<*mut c_void> = (0..4).map(|index| base.add(index).cast()).collect();
            zirk_rt_push_frame(roots.as_mut_ptr(), 4);
            let original = 0;
            let clone = 1;
            let again = 2;
            let piece = 3;
            *base.add(piece) = crate::string::alloc_owned("0123456789abcdef");
            // A result of a result, long enough to live in an append buffer.
            *base.add(original) =
                crate::string::zirk_str_concat(*base.add(piece), *base.add(piece));
            *base.add(original) =
                crate::string::zirk_str_concat(*base.add(original), *base.add(piece));
            let expected = text(*base.add(original));
            *base.add(clone) = crate::string::zirk_str_clone(*base.add(original));
            *base.add(again) = crate::string::zirk_str_clone(*base.add(clone));

            *base.add(piece) = crate::string::alloc_owned("X");
            crate::string::zirk_str_set(*base.add(original), 0, 1, *base.add(piece));
            collector::set_threshold_for_tests(1);
            for _ in 0..8 {
                crate::string::alloc_owned(&"z".repeat(160));
            }

            assert_eq!(text(*base.add(clone)), expected);
            assert_eq!(text(*base.add(again)), expected);
            crate::string::zirk_str_set(*base.add(clone), 1, 1, *base.add(piece));
            assert_eq!(text(*base.add(again)), expected);
            zirk_rt_pop_frame();
        }
    }

    #[test]
    fn a_string_clone_keeps_the_text_it_shares_alive() {
        let _guard = reset_state();
        collector::set_threshold_for_tests(1);
        unsafe {
            let mut original = crate::string::alloc_owned("first");
            let mut clone = std::ptr::null_mut::<c_void>();
            let mut second = std::ptr::null_mut::<c_void>();
            let mut roots = [
                (&raw mut original).cast::<c_void>(),
                (&raw mut clone).cast::<c_void>(),
                (&raw mut second).cast::<c_void>(),
            ];
            zirk_rt_push_frame(roots.as_mut_ptr(), 3);
            // Once of an unmodified string, once of a replacement.
            clone = crate::string::zirk_str_clone(original);
            let mut piece = crate::string::alloc_owned("F");
            let mut piece_roots = [(&raw mut piece).cast::<c_void>()];
            zirk_rt_push_frame(piece_roots.as_mut_ptr(), 1);
            crate::string::zirk_str_set(original, 0, 1, piece);
            second = crate::string::zirk_str_clone(original);
            original = std::ptr::null_mut();
            // Every allocation collects at this threshold.
            for _ in 0..4 {
                crate::string::alloc_owned("garbage");
            }
            assert!(original.is_null());
            assert_eq!(text(clone), "first");
            assert_eq!(text(second), "First");
            zirk_rt_pop_frame();
            zirk_rt_pop_frame();
        }
    }
}
