# Qubic CLI cryptography

The files in this directory were copied from:

- Repository: <https://github.com/qubic/qubic-cli>
- Commit: `1239ba44dea605d764f90779802c382664a9e273`
- Files: `k12_and_key_utils.h`, `key_utils.h`, and `LICENSE.md`

`QubicSwap Desktop` uses this native KangarooTwelve and FourQ implementation for
Qubic-compatible key derivation and SchnorrQ signing. The upstream license is
preserved in `LICENSE.md`.

Local cleanup patch in `k12_and_key_utils.h`: compiler-resistant volatile writes clear
explicit scratch buffers at scope exit. This covers the K12 hash nodes, signing
key and nonce buffers, Montgomery products, fixed-base scalar recoding and point
buffers, and the field-arithmetic arrays used by that signing/key-derivation path.
Caller-owned inputs and public-key/signature outputs are preserved. Hash state
initialization, algorithm order, and cryptographic outputs are unchanged.

Local byte-buffer patch (MAC-NATIVE-01): K12 stores its state in actual 64-bit
lanes and reads external byte inputs with `memcpy`. Padding/chaining values use
the state's character view. Point encoding writes the sign bit through byte 31;
signing uses typed nonce/hash/scalar arrays and copies the final scalar into the
caller-owned signature. Verification copies its input scalar into typed storage.
`../qubic.cpp` also uses a typed private scalar. Rust slices and the readonly
55-byte libsodium seed allocation need no lane alignment. The scoped seed stays
in protected memory; no ordinary seed copy or allocation fallback was added.

The patch preserves the native C ABI, arithmetic order, hash padding, identity
encoding and signatures. The new signing scalar scratch is wiped. See
[the verification record](../../../docs/security-review/README.md#cryptography-and-compatibility) for ASan/UBSan, byte-for-byte
pre-fix vectors, independent crypto verification and official vault restoration.

Local Windows ARM64 portability patch: `_M_ARM64` selects `<intrin.h>` and
explicit unsigned carry, borrow and two-lane shift helpers. A full product uses
the low 64-bit multiplication and MSVC's ARM64-supported
[`__umulh`](https://learn.microsoft.com/en-us/cpp/intrinsics/umulh) for the high
64 bits. Existing macOS ARM64 and x64 arithmetic helpers are unchanged.

The shared multiplication, Montgomery reduction and scalar truncation routines
finish product/carry writes before consuming their output limbs. Separate
statements remove the operand-evaluation-order dependency exposed by MSVC ARM64;
the arithmetic and cryptographic outputs stay the same. New product/carry
scratch in the multiplication and reduction routines is wiped at scope exit.

This cleanup does not guarantee erasure of compiler-generated copies, expression
intermediates, CPU registers, or every scalar lane in the Keccak permutation.
`key_utils.h` and `LICENSE.md` remain unmodified upstream files.
