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
objects it reaches, preserving sharing and cycles. `clone()` on an `Array`,
`List` or `Map` copies its elements and map values in the same way, at any
depth, with one copy per source object. Map keys and set elements that are
matched by identity, such as class instances, stay shared, so lookup still
works on the copy. `String` map keys and set elements are stored and handed out
as copies.

An element or map value must be `Clone`; a type parameter needs
`T from Clone`. When an element or map value is an instance of a class that
declares `clone()` returning that class, the collection clone calls it, also
through a tuple, enum payload, union or nullable that holds it, once for each
place that holds the instance. A clone through a class variable follows that
class: a declared `clone()` is dispatched, and otherwise the instance is copied
as the class it is, so every subclass must be `Clone`. A slice makes a new
collection with the same elements.

The rules of `inmut::strict` do not change.

## Reasons

- The compiler already behaves this way.
- A copy on every read would make each tree walk cost the size of the tree.

## What is lost

Code can change an object that it reached through a read. Call `clone()` when
that matters. A collection `clone()` costs the size of what it copies; a
collection of plain values is one buffer copy. A class with a collection field
does not derive `Clone`, so copying such a graph takes code written by hand.
