# Memory Model

The public model defines values, complete references, projected values, places,
identity, mutation, concurrency safety, and observable lifetime. Stack, heap,
regions, moves, reference counting, and garbage collection are internal
strategies that may be combined.

Representation cannot change equality, identity, or observable lifetime.
Objects retain identity even if the runtime moves their storage. `==` compares
structure; `is` observes stable reference identity.

Assigning a complete reference shares it. Reading an attribute, index,
destructured component, or iterator item yields the stored value: a value is
copied and a reference is shared. A slice is a new collection that holds the
same elements. Using the same expression as an assignment place writes original
storage. `clone()` is how a program asks for an independent copy. These are
language rules, not GC side effects.

---

**Previous:** [← Memory and Safety](README.md) · **Next:** [ Stack and Heap](02-stack-and-heap.md)
