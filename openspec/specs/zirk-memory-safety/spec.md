# zirk-memory-safety Specification

## Purpose
Defines managed-memory guarantees, dependent and weak references, native views,
pointers, unsafe rollback, irreversible commit, and safety diagnostics.

## Requirements

### Requirement: Strategy-neutral automatic memory

Zirk SHALL reclaim unreachable managed memory including cycles without exposing GC, ownership, regions, moves, or reference counting as mandatory source semantics, and representation changes MUST preserve identity and observable lifetime. This guarantee covers all runtime-allocated opaque handles, including `String` and `Char` values.

#### Scenario: Runtime moves an object

- **WHEN** the runtime relocates a live managed object
- **THEN** safe references remain valid and `is` observes the same identity

#### Scenario: A string becomes unreachable

- **WHEN** a `String` value produced by concatenation, conversion, or slicing is no longer reachable from any root
- **THEN** the collector reclaims both the handle and its bytes

#### Scenario: A character becomes unreachable

- **WHEN** a `Char` value produced by `String[index]` or `Char` literal materialization is no longer reachable from any root
- **THEN** the collector reclaims the character object

### Requirement: Deterministic cleanup belongs to resources

Managed objects MUST NOT expose general-purpose finalizers whose timing is observable, and deterministic cleanup SHALL use `Resource<E>` and `match with`.

#### Scenario: Managed object becomes unreachable

- **WHEN** an ordinary managed object becomes unreachable
- **THEN** the program cannot depend on a destructor running at that moment

### Requirement: Weak references

`Weak<T>` SHALL NOT keep its referent alive, SHALL require `upgrade(): T?` before safe use, and SHALL expose `is_alive: Boolean` only as an observational hint subject to concurrent change.

#### Scenario: Weak referent was reclaimed

- **WHEN** `upgrade()` is called after no strong reference keeps the referent alive
- **THEN** it returns `null` rather than exposing reclaimed memory

### Requirement: Checked dependent lifetimes

Native views, pinned borrows, borrowed iterators, resource-derived handles, and internal-storage views MUST NOT escape the lifetime of their owner, and the compiler SHALL enforce this without requiring public lifetime syntax.

#### Scenario: Native view escapes its borrow

- **WHEN** code attempts to return a `NativeSlice<T>` whose validated owner ends in the function
- **THEN** compilation fails with the owner and escape path identified

### Requirement: Aggregate clone runs declared clones
The `clone()` of a tuple, enum or union SHALL copy each class it holds with the `clone()` that class declares, at any depth, and SHALL fail at compile time when a declared `clone()` does not answer its own class.

#### Scenario: Tuple holding a class with a declared clone
- **WHEN** a tuple holding an instance of a class that declares `clone()` is cloned
- **THEN** that method produces the instance held by the copy

### Requirement: Deep clone graph semantics

Deep `clone()` SHALL create new identity for cloned reference objects, preserve internal sharing and cycles within the new graph, and fail at compile time when the declared graph contains a non-`Clone` resource, pointer, lock, task, or other member.

#### Scenario: Graph contains shared child

- **WHEN** two source fields refer to the same clonable child and the root is cloned
- **THEN** the two cloned fields refer to one new cloned child rather than the source child or two unrelated copies

#### Scenario: Graph contains a cycle

- **WHEN** a clonable object's field reaches back to an ancestor already being cloned in the same `clone()` call
- **THEN** the clone completes without infinite recursion and the cloned cycle mirrors the source cycle among new identities

#### Scenario: Graph reaches a non-Clone member

- **WHEN** a class declares a field of type `Resource`, `Pointer<T>`, a lock, `Task<T>`, or another type that is not `Clone`
- **THEN** compilation rejects deriving or using `Clone` for that class, naming the offending field

### Requirement: Closed unsafe operation set

Raw pointer creation, dereference, arithmetic and representation casts; unsafe native calls; unchecked native construction; untagged native-union access; weak atomic ordering (`AtomicOrder.relaxed` / `.acquire` / `.release` / `.acq_rel`); and manual safety-contract implementation SHALL require an explicit unsafe boundary. An `Atomic<T>` operation outside `unsafe` SHALL use sequentially consistent ordering. `Atomic<T>` SHALL store only supported scalar payloads inline in its GC-managed allocation; managed pointers remain unsupported because this contract defines no atomic rooting protocol.

#### Scenario: Safe code dereferences a pointer

- **WHEN** code dereferences `Pointer<T>` outside an unsafe block
- **THEN** compilation fails and identifies the required unsafe operation

#### Scenario: Weak atomic ordering outside unsafe

- **WHEN** an atomic operation requests `AtomicOrder.relaxed` outside an unsafe block
- **THEN** compilation fails and identifies the required unsafe operation
### Requirement: Pointer and native-view behavior

Pointer arithmetic SHALL be measured in elements, byte offsets SHALL be explicit, null pointers SHALL be permitted only as raw native values, and validated `NativeSlice<T>`/`NativeSliceMut<T>` views SHALL carry bounded extent and lifetime.

#### Scenario: Null raw pointer is inspected

- **WHEN** native code returns a null `Pointer<T>`
- **THEN** `is_null` can inspect it without creating a nullable safe reference

#### Scenario: View indexing stays bounds-checked

- **WHEN** safe code indexes a validated `NativeSlice<T>`/`NativeSliceMut<T>` with an out-of-range position
- **THEN** the operation fails with a controlled bounds error rather than reading or writing outside the validated extent

#### Scenario: Construction validates before a view exists

- **WHEN** `pointer.as_slice(length)` or `pointer.as_slice_mut(length)` is called with a null pointer, misaligned address, or unrepresentable extent
- **THEN** construction returns `Error` and no `NativeSlice<T>`/`NativeSliceMut<T>` value is produced

### Requirement: Transactional unsafe mutation

An ordinary unsafe block SHALL isolate and journal writes to Zirk-managed state and validated native ranges, SHALL commit them on success, and SHALL close newly acquired resources and roll them back on a controlled `Error`, exception, runtime trap, or cancellation before commit.

#### Scenario: Validation fails after managed writes

- **WHEN** an unsafe block mutates managed state and then propagates a validation `Error`
- **THEN** the managed state is restored to its pre-block value before the error escapes

### Requirement: Irreversible commit boundary

External I/O, unknown-effect FFI, volatile or device memory, manual release, concurrently observable publication, and raw writes without proven provenance and extent MUST occur inside an explicit `commit {}` region within unsafe code.

#### Scenario: Socket send appears in reversible region

- **WHEN** unsafe code attempts to send network bytes before an explicit commit boundary
- **THEN** compilation fails because the effect cannot be rolled back

### Requirement: Unsafe transaction isolation

An unsafe transaction MUST NOT suspend, await, spawn a task or thread, or expose tentative state to another execution context, and entering `commit` SHALL publish pending reversible writes before irreversible effects execute.

#### Scenario: Await appears in unsafe transaction

- **WHEN** an ordinary transactional unsafe block contains `await`
- **THEN** compilation fails and requires completion or commit before suspension

#### Scenario: Commit publishes pending writes before an irreversible effect

- **WHEN** an `unsafe {}` block has journaled managed writes and then enters `commit {}`
- **THEN** every journaled write is durably committed before `commit`'s own body executes

### Requirement: Honest failure boundary

Zirk SHALL guarantee rollback only for controlled failures detected before irreversible commit and MUST NOT claim recovery after arbitrary native corruption, invalid instructions, abrupt process termination, or true undefined behavior.

#### Scenario: Development sanitizer detects invalid native access

- **WHEN** a development build detects an invalid native access before corruption
- **THEN** it may raise a controlled trap and roll back the still-reversible transaction

### Requirement: Unsafe journal rolls back on non-exceptional exits

An `unsafe { ... }` block whose journal has not been committed by `commit { ... }` SHALL roll back all recorded writes when control leaves the block through `return`, `break`, or `continue`.

#### Scenario: return inside unsafe rolls back

- **WHEN** a `return` statement appears inside an `unsafe { ... }` block that has recorded slot or field writes
- **THEN** the compiler emits a `JournalRollback` for that block before the function returns

#### Scenario: break inside unsafe rolls back

- **WHEN** a `break` statement appears inside an `unsafe { ... }` block
- **THEN** the compiler emits a `JournalRollback` for that block before jumping to the loop's `break_to` target

#### Scenario: continue inside unsafe rolls back

- **WHEN** a `continue` statement appears inside an `unsafe { ... }` block
- **THEN** the compiler emits a `JournalRollback` for that block before jumping to the loop's `continue_to` target

#### Scenario: nested try and unsafe cleanup order is lexical

- **WHEN** `try { unsafe { ... return ... } }` or `unsafe { try { ... return ... } }` is compiled
- **THEN** `finally` and `JournalRollback` are emitted in the order they were lexically entered, from innermost to outermost

#### Scenario: commit prevents rollback

- **WHEN** `commit { ... }` is executed inside `unsafe { ... }` before a `return`/`break`/`continue`
- **THEN** the journal is committed and no `JournalRollback` is emitted for that `unsafe` frame

### Requirement: inmut::strict rejects mutating method calls

An `inmut::strict` reference SHALL NOT be used as the receiver of a method that mutates `this`. Since `mut` is no longer a written method modifier, the compiler SHALL infer mutating methods: a method mutates if its body writes to `this.*` (directly or through a place rooted at `this`) or calls another method on `this` that mutates, computed by fixed-point over the call graph. The diagnostic for a rejected call SHALL identify the mutation chain (call → callee → the `this` write) so the reason is visible without any user-written marker. Methods with no analyzable body (for example `extern "C"`) SHALL be assumed mutating for this check.

#### Scenario: Mutating call on strict reference

- **WHEN** `p: inmut::strict Point` and `p.move()` is called where `move` writes `this.x`
- **THEN** compilation fails with a strict-mutation diagnostic that names the `this` write

#### Scenario: Non-mutating call on strict reference is allowed

- **WHEN** `p: inmut::strict Point` and `p.distance()` is called where `distance` only reads `this`
- **THEN** the call type-checks and compiles

#### Scenario: Transitively mutating call on strict reference

- **WHEN** `p.reset()` is called on a strict reference and `reset` calls `helper`, which writes `this.count`
- **THEN** compilation fails and the diagnostic shows the chain `reset → helper → this.count = ...`

#### Scenario: Plain inmut receiver is unrestricted

- **WHEN** `p: inmut Point` (not strict) calls a mutating method
- **THEN** the call compiles normally

### Requirement: Native view provenance is tracked

The compiler SHALL track the known extent of a `NativeSlice<T>`/`NativeSliceMut<T>` constructed from `Pointer.from(place).as_slice(n)` and SHALL reject uses that exceed that extent.

#### Scenario: View exceeds known extent

- **WHEN** `Pointer.from(arr).as_slice(100)` is used and the compiler can prove `arr` has fewer than 100 elements
- **THEN** compilation fails with an extent diagnostic

#### Scenario: View within known extent is accepted

- **WHEN** `Pointer.from(arr).as_slice(100)` is used and `arr` has at least 100 elements
- **THEN** the expression type-checks

### Requirement: Root enumeration spans suspended tasks

Automatic memory management SHALL keep a reference reachable while any live task
can still reach it, whether that task is running, ready, suspended at a safe
point, or executing structured cleanup. Root enumeration SHALL walk one
shadow-stack chain per task, including references that live only in a
compiler-managed temporary at a suspension point, references queued inside a
channel, and a `Task<T>` result that has not been consumed.

#### Scenario: Suspended task reference is not reclaimed

- **WHEN** a collection runs while a task is suspended holding the only reference to an object
- **THEN** the object is retained and is intact when the task resumes

#### Scenario: Channel-queued reference is not reclaimed

- **WHEN** a collection runs while a reference sits unreceived in a channel and no other reference exists
- **THEN** the reference is retained until it is received or the channel becomes unreachable

### Requirement: Transfer and Share govern concurrency boundaries

Safe Zirk SHALL derive non-forgeable `Transfer` and `Share` properties and SHALL
enforce them where a value crosses into or out of a concurrent execution context:
`task` creation and captures, `task scope` results, channel send and receive, and
`select` branch values. Value types and projections SHALL cross by copy. A
complete `inmut::strict` reference MAY be shared. An exclusive mutable complete
reference MAY be transferred, after which the origin SHALL NOT use it until it
returns through a structured result or a channel. A cloned reference SHALL cross
as an independent graph. A mutable alias that would stay usable by a parent while
a child can mutate it SHALL be rejected, with a diagnostic naming transfer,
strict immutable sharing, cloning, or a channel.

#### Scenario: Overlapping mutable alias across a task boundary

- **WHEN** a task captures a mutable reference that the parent keeps mutating
- **THEN** compilation fails and names the resolutions

#### Scenario: Transferred reference is unusable by the sender

- **WHEN** a parent transfers an exclusive mutable reference to a child and then reads it
- **THEN** compilation fails because the reference was transferred and has not returned

### Requirement: Single-threaded delivery still enforces the data-race analysis

The `Transfer` and `Share` analysis SHALL be enforced for roadmap Phase 5 steps
1 to 3 even though the executor is single-threaded, so that a logical race —
where one task observes shared mutable state, suspends, and resumes after another
task has mutated it — is rejected at compile time and so that later phases that
introduce real parallelism inherit an already-enforced analysis rather than a
retrofit.

#### Scenario: Logical race across a suspension is rejected

- **WHEN** two concurrent tasks access one ordinary mutable collection with at least one mutation and without transfer or strict sharing
- **THEN** compilation fails regardless of the single-threaded executor and regardless of whether an interleaving happened to be observed

### Requirement: Parallel roots and race boundaries are safe

Root enumeration SHALL include parked worker stacks as well as suspended task
roots. The `Transfer` and `Share` analysis SHALL reject a mutable alias that
crosses a parallel boundary while remaining usable outside it.

#### Scenario: True race across a parallel boundary is rejected
- **WHEN** a `parallel` region mutates a shared mutable list also accessible by its parent
- **THEN** compilation fails and identifies the transfer, sharing, synchronization, or cloning boundary

### Requirement: Collector roots are validated managed references

The collector SHALL only inspect headers of addresses proven to identify a currently allocated managed object. Compiler-generated roots and managed field descriptors SHALL never classify raw native pointers or foreign runtime allocations as managed references. An invalid candidate SHALL NOT be dereferenced.

#### Scenario: Raw native pointer is not a collector root
- **WHEN** a safe frame contains a `Pointer<T>` value that points outside the managed heap
- **THEN** root enumeration does not interpret that address as a managed object

#### Scenario: Invalid descriptor candidate is encountered
- **WHEN** a candidate reference does not identify a current managed allocation
- **THEN** the collector reports a deterministic internal runtime failure without reading or writing through the candidate address

### Requirement: Runtime-owned reference edges remain reachable

Every managed reference stored in a supported collection, exception cache, closure environment, channel payload, or compiler-managed temporary SHALL remain reachable for the lifetime of its owning managed value or live execution context. Side tables SHALL be pruned when their owner is reclaimed and SHALL not retain owners indefinitely.

#### Scenario: Collection is the only owner of a value
- **WHEN** a collection is the only reachable value that contains a managed reference and collection runs
- **THEN** the referenced object remains valid until the collection removes the edge or becomes unreachable

#### Scenario: Exception metadata owner is reclaimed
- **WHEN** an exception with cached metadata becomes unreachable and collection runs
- **THEN** the exception and metadata may be reclaimed, and no stale cache entry can be observed after address reuse

### Requirement: Managed graph traversal is independent of native stack depth

Garbage-collector marking and deep cloning SHALL terminate for finite reachable graphs without using native call-stack depth proportional to graph depth. Deep clone SHALL continue to preserve cycles and shared-child identity.

#### Scenario: Deep acyclic object graph is marked
- **WHEN** collection traverses a finite object graph deeper than the native recursion stack can safely represent
- **THEN** marking completes or reports a controlled allocation failure without stack overflow

#### Scenario: Deep graph is cloned
- **WHEN** a finite clonable graph contains a long chain and shared or cyclic edges
- **THEN** cloning preserves graph identity relationships without native stack overflow

### Requirement: Strict field immutability applies to object properties
A property declared `inmut::strict` by a class or contract SHALL NOT be writable through any projection, regardless of whether its containing reference is `mut` or `inmut`.

#### Scenario: Strict contract property written through mutable object
- **WHEN** a mutable object conforms to a contract with an `inmut::strict` property and code writes that property
- **THEN** compilation fails with a strict-property write diagnostic

### Requirement: Dynamic object mutation follows reference mutability
Adding, replacing, or removing a dynamic property SHALL be treated as mutation of the referenced object and SHALL follow existing alias rules: `inmut` prevents rebinding but permits referent mutation, while `inmut::strict` prevents reachable mutation. A successful contract conformance SHALL seal the object's key set without changing its identity or bypassing strict-reference restrictions on property values.

#### Scenario: Strict alias prevents dynamic mutation
- **WHEN** a program adds a dynamic property while an `inmut::strict` alias to the same object remains accessible
- **THEN** the checker rejects the write under the existing mutable-alias rules

#### Scenario: Contract sealing is visible through aliases
- **WHEN** one alias successfully applies a contract to an object
- **THEN** every alias observes the sealed key set and cannot add or remove properties

#### Scenario: Nested references remain managed
- **WHEN** a dynamic property stores a managed object reference
- **THEN** ownership, lifetime, transfer, and collection rules apply to that reference as they do to other managed object fields

### Requirement: Tagged unions are safe managed values
The runtime and collector SHALL use a verified union tag to trace only managed-reference fields in the active payload. Union copies, moves, captures, returns, and nested aggregate storage SHALL preserve the active tag and payload together. Invalid internal tags SHALL fail as controlled runtime corruption diagnostics and SHALL NOT cause the collector to interpret arbitrary payload bytes as pointers.

#### Scenario: Reference alternative remains live
- **WHEN** a union containing the only live reference to an object is stored in a local or suspended task and collection runs
- **THEN** the object remains reachable while that union value is live

#### Scenario: Scalar payload is not traced as a pointer
- **WHEN** a scalar alternative's bits happen to resemble a managed address
- **THEN** the collector does not treat them as a reference

#### Scenario: Nested union traces its active member
- **WHEN** a union payload contains another union with a managed reference
- **THEN** tracing follows the active tags recursively and retains the nested reference

#### Scenario: Corrupt tag does not dereference payload
- **WHEN** runtime validation encounters an out-of-range union tag
- **THEN** execution fails in a controlled way before payload tracing or projection

### Requirement: Generic collection entries trace only their live managed fields
The collector SHALL trace each managed reference held by a live `Map<K, V>`, `Set<T>`, `Deque<T>`, `PriorityQueue<T>`, `Queue<T>`, or `Stack<T>` according to the complete concrete entry layout. Tracing SHALL recurse through tuples, records, nullable values, payload enums, and active union alternatives. It SHALL ignore scalar bits, inactive union storage, deleted entries, and hash/index metadata. Collection removal or reclamation SHALL release entry edges without leaving stale roots or side-table owners.

#### Scenario: Nested value in a map retains its reference
- **WHEN** a reachable map contains the only reference to an object nested in a tuple, enum payload, nullable, or union value and collection runs
- **THEN** the object remains live while the association exists

#### Scenario: Set retains a reference-bearing element
- **WHEN** a reachable set contains the only reference to an object nested in a hashable aggregate and collection runs
- **THEN** the object remains live until its element is removed or the set is reclaimed

#### Scenario: Inactive union bytes are not traced
- **WHEN** a live collection entry contains a union whose active alternative has no references and inactive payload bytes resemble a managed address
- **THEN** the collector does not treat those bytes as a live reference

#### Scenario: Removal releases nested edges
- **WHEN** the only collection entry referencing an object is removed and collection runs
- **THEN** the removed edge does not retain the object or leave a stale reference in collection metadata

### Requirement: Algebraic collection payloads remain traced through every mutation boundary

Every admitted tuple, nullable, enum, and union payload stored in a managed collection SHALL expose all transitive managed references to the collector. Insertion, replacement, growth, removal, iteration, snapshots, clone, scope exit, and collection destruction SHALL update roots and release ownership consistently. Supported narrowing and match operations SHALL retain the selected payload while it is in use.

#### Scenario: Force collection after insertion and replacement

- **WHEN** a managed object is reachable only through a nested algebraic value in a supported managed container and collection runs after insertion or replacement
- **THEN** the object remains live while reachable and the replaced payload becomes reclaimable when no other root remains

#### Scenario: Remove and iterate during collection stress

- **WHEN** a supported container is iterated, mutated through its permitted API, and subjected to repeated collection at allocation and cleanup boundaries
- **THEN** no live payload is reclaimed, no stale payload is read, and removed references are eventually released

#### Scenario: Match retains managed payload during unwinding

- **WHEN** a narrowed union payload contains managed references and its branch exits through a catchable error or cleanup path
- **THEN** references remain valid through the branch and cleanup runs exactly once before they become collectible
