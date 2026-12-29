Stages follow design.md. The owner approved D1 and D2 on 29 December 2026. Stages 8, 9, and 10 start only after the owner records the decision named in their first task. Run every build and test through `./scripts/artifacts.py run --`.

## 1. No silent failures

- [x] 1.1 Reproduce on the current integration branch the dropped method route, the dropped class body, and the crash on a correct call to a generated method; verify each has a failing test.
- [x] 1.2 Take the crash fix from the integration branch; verify a correct call runs natively and interpreted, and a missing argument gets the ordinary diagnostic.
- [x] 1.3 Resolve each route once into a complete description or a diagnostic, covering every case that is skipped today and serving unmapped errors as the bounded 500 response; verify one test per case.
- [x] 1.4 Make route generation and `zirk openapi` consume the resolved routes; verify a test that requests every documented path and finds no 404.
- [x] 1.5 Correct the feature status and limitations for method routes and class bodies, and note the gap in `framework-grade-metaprogramming`; verify the documentation checks pass.

## 2. Wrappers without allocation

- [x] 2.1 Add to the decorator benchmark the cases that store, branch, repeat, mix `Before` with `Around`, and wrap a multi-statement function; verify it reports objects per call for each.
- [x] 2.2 Detect whether `next` escapes a wrapper body; verify unit tests for direct, repeated, stored, passed, and captured uses.
- [x] 2.3 Emit layers whose `next` does not escape as direct calls; verify zero wrapper allocations in the cases of 2.1 and that the wrapper parity suite passes natively and interpreted.
- [x] 2.4 Add a test that compares the lowered code of a forwarding wrapper with the undecorated function; verify it fails if a layer survives.
- [ ] 2.5 Record time and executable size for 1, 3, 100, and 1,000 applications; verify the report gives the owner what is needed to decide on the three-wrapper limit.

## 3. Complete routes

- [x] 3.1 Serve routes on methods with the instance from the provider graph; verify application, request, and missing-provider tests.
- [x] 3.2 Bind class JSON bodies through their checked codec; verify valid, malformed, oversized, and wrong-media-type requests.
- [x] 3.3 Bind query, header, and cookie parameters with defaults and optional values; verify present, absent, repeated, and malformed values.
- [x] 3.4 Add a demo with one controller class, two methods, and a class body; verify every documented path answers and the demo's output is checked.

## 4. Forward any argument list (D1)

- [x] 4.1 Record the owner's choice between `next(...)` and `next.forward()` and add the requirement; verify `openspec validate --strict` passes.
- [x] 4.2 Implement the chosen form in the parser, checker, formatter, and editor grammars; verify one decorator on functions with zero, one, labelled, default, variadic, and generic parameters.
- [x] 4.3 Reject the form outside a call to `next`; verify the diagnostic and its suggested fix.

## 5. Decorators from packages

- [x] 5.1 Resolve shared decorators from source packages, including their private helpers; verify the import, not-shared, and name-clash tests.
- [x] 5.2 Define the versioned decorator section of `.zpkg` following the existing templates; verify round-trip, tampering, and unknown-version tests.
- [x] 5.3 Expand decorators from an artifact with the purity check and limits of the consumer; verify the program gives the same output from source and from the artifact without source.
- [ ] 5.4 Include the package identity and decorator content in the expansion cache key; verify that a changed package version invalidates only its own applications.
- [x] 5.5 Move the demo controller's decorators to a package; verify the demo still answers every path.

## 6. Read the decorators of own members (D2)

- [x] 6.1 Record the owner's decision and amend the target-local metadata requirement; verify `openspec validate --strict` passes.
- [x] 6.2 Expose resolved identity and evaluated arguments of each member's decorators; verify imported and renamed decorators are recognized and sibling classes remain inaccessible.
- [x] 6.3 Add member applications to the cache key of the class; verify that changing one member's argument recomputes its class and no other.
- [x] 6.4 Build `@Controller(prefix)` with `@Get` and `@Post` in a package; verify server and API document agree on the final paths.

## 7. Inspect generated code

- [ ] 7.1 Print generated declarations as Zirk source; verify the printed declarations parse again to the same structure.
- [ ] 7.2 Add `zirk expand FILE` and `--decorator NAME`; verify stable output for added members, wrappers, and routes, and the failure case.

## 8. Custom validators (D3)

- [ ] 8.1 Record the owner's decision on when validators run and add requirements; verify `openspec validate --strict` passes.
- [ ] 8.2 Run pure validator functions on route parameters; verify the handler is not called on failure and the 400 response does not reveal the value.

## 9. Generated methods that use fields (D4)

- [ ] 9.1 Compare two designs in a throwaway experiment that generates `to_text` for a class; verify the note shows user code, errors, and a name clash for each.
- [ ] 9.2 Record the owner's decision and write its requirements and tasks as a separate change; verify `openspec validate --strict` passes.

## 10. Library-defined metadata (D5)

- [ ] 10.1 Design typed metadata declared by a library, its aggregation order, and versioning, using scheduled jobs as the example; verify the note covers two packages with different versions.
- [ ] 10.2 Record the owner's decision and write its requirements and tasks as a separate change; verify `openspec validate --strict` passes.

## 11. Close each delivered stage

- [x] 11.1 Update decorator semantics, handbook, feature status, and limitations with what the stage delivers; verify every new example is compiled by the tests.
- [ ] 11.2 After the stage is committed and merged, run `./scripts/sync-website-content.sh` with a reviewed `--audit-date`; verify both repositories and report both revisions.

## 12. Paused on 29 December 2026: resume here

The branch waits until the integration work closes. The quick check against `feat/harden-optimize-complete` at `4016d755`, clippy, and the wrapper, demo, and route suites passed.

- [ ] 12.1 Repeat `decorator_packages`. It failed only in the new `a_package_can_apply_its_own_wrappers_and_generate_codecs`, whose package used a promoted constructor field. The package now declares the field; verify the suite passes, since the fix of `zirk package create` for packages that apply their own wrappers is not verified until then.
- [ ] 12.2 Repeat the HTTP selection of `end_to_end` (`controller wrapped_function consent json http_ nestjs fastapi`). It was stopped after 80 of 85 tests passed, with no failure.
- [ ] 12.3 Merge the current integration branch. `4016d755` is included; `2f70083c` conflicts in `crates/zirk-ir/src/lower.rs`.
- [ ] 12.4 Write route parameters only as `/:id`, as `HTTPRouter` does (the owner's decision), and reject `{id}` with a diagnostic that shows the new form. Update demos 62 and 65, their tests, `docs/DECORATOR_SEMANTICS.md`, and `docs/01_plantilla_zirk.md`; the API document keeps `{id}`. Verify the route, metadata, and OpenAPI tests. Its own commit, after the delivery.
- [ ] 12.5 Accept a promoted constructor field in a class with a generated `JSONCodec`: `class Point implements JSONCodec<Point> { construct(public x: Int32) {} }` fails with E0423. The integration branch has the same failure.
- [ ] 12.6 Apply the default of a decorator parameter when a wrapper or class decorator is applied without arguments: `fn dec Say(label: String = "hi")` applied as `@Say` fails with E0497. The integration branch has the same failure.
- [ ] 12.7 Accept a field with a length decorator in a class with a generated `JSONCodec`; today `InvalidArgumentError` escapes the generated decoder with E0434.
- [ ] 12.8 Rerun the decorator benchmark for 2.5. Compile and link, release: 1 application 657 ms without decorators and 549 with; 3 applications 617 and 667; 100 applications 1,286 and 3,709. 1,000 undecorated functions take 36,143 ms, and 1,000 applications are rejected by the limit of 10,000 generated nodes. The cost per call is not measured on this version.
