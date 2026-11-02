# Decorator Implementation Status

Generated from [`DECORATOR_SUPPORT_MATRIX.md`](DECORATOR_SUPPORT_MATRIX.md).
Run `python3 scripts/generate-decorator-status.py` after reviewing matrix evidence.

**Overall status: partial.** The matrix contains 9 partial row(s) and 0 not-implemented row(s). No blanket claim of full backend parity is made.

| ID | Target/context | Delivery status |
| --- | --- | --- |
| DEC-01 | `class` concrete or abstract | Partial |
| DEC-02 | `attribute` stored field | Partial |
| DEC-03 | `function` free function | Partial |
| DEC-04 | `method` concrete method | Partial |
| DEC-05 | `method` abstract/contract/trait signature | Supported: inspection only |
| DEC-06 | `parameter` function or concrete method | Partial |
| DEC-07 | `parameter` initializer | Partial |
| DEC-08 | `parameter` lambda | Partial |
| DEC-09 | `.zpkg` exported generated API | Partial |
| DEC-10 | Signed package registry delivery | Partial: hosted interoperability unverified |

A row status summarizes the documented delivery boundary; it does not replace its phase-level evidence. Only matrix cells with linked passing fixtures or explicit exclusions may support a claim. HTTPS and yank/unyank behavior has deterministic loopback fixture coverage; interoperability with an independently hosted registry remains unverified. Browser package import supports the linked generic-template subset; see the matrix for excluded forms.
