# ADR-029: Reading a reference shares the object

- Status: accepted
- Date: 2026-12-28

## Context

The documents said that reading a field, element, iterated item, destructured
component or pattern binding made a deep independent copy, and required `Clone`.
The compiler never did that: both the native backend and the interpreter share
the object.

## Decision

Reading a place yields the stored value. A value type (scalar, tuple, enum,
range) is copied. A reference type (class instance, `String`, `Array`, `List`,
`Map`, `Set`, `Object`) shares the same object. A copied tuple or enum still
shares the references it holds. No `Clone` is needed.

Copying is explicit. `clone()` on a class instance, tuple or enum copies the
objects it reaches, preserving sharing and cycles. `clone()` on a collection
makes a new collection that holds the same elements. A slice also makes a new
collection with the same elements. `String` map keys and set elements are stored
and handed out as copies.

The rules of `inmut::strict` do not change.

## Reasons

- The compiler already behaves this way.
- A copy on every read would make each tree walk cost the size of the tree.

## What is lost

Code can change an object that it reached through a read. Call `clone()` when
that matters. A collection `clone()` does not copy its elements, and a class
with a collection field does not derive `Clone`, so copying such a graph takes
code written by hand.
