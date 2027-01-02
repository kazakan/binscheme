# Working on binscheme

- `docs/spec.md` defines the language and the binary format. Change the format only when that is the task, and change the specification, the code and the tests together.
- `crates/binscheme` is the parser and the codec, `crates/binscheme-py` connects it to the Python package in `python/binscheme_parser`.
- Before a pull request, run:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test -p binscheme
pip install . pytest && pytest
```

## Fuzzing

`fuzz` reads damaged data and changed schemas with the Rust core for as long as you let it, and checks that nothing crashes, hangs or uses up the memory, and that what is written can be read again. Run it on Linux or macOS after changes to the parser or the codec:

```bash
rustup toolchain install nightly --profile minimal
cargo install --locked cargo-fuzz
python fuzz/seeds.py  # the samples and schemas to start from
cargo +nightly fuzz run formats -- -max_total_time=600 -timeout=5 -max_len=5000
cargo +nightly fuzz run schemas -- -max_total_time=600 -timeout=5 -max_len=5000
```

When it finds something, `cargo +nightly fuzz run formats fuzz/artifacts/formats/crash-...` repeats it. Add a small test for it to `crates/binscheme/tests`, because the files in `fuzz/corpus` and `fuzz/artifacts` are not in the repository.

## Contracts

Some functions say above their signature what they need and what they promise:

```rust
#[cfg_attr(kani, kani::requires(1 <= bits && bits <= 64))]
#[cfg_attr(kani, kani::ensures(|value| bits == 64 || value >> bits == 0))]
```

[Kani](https://model-checking.github.io/kani/) proves them, for all inputs up to the sizes in the `proofs.rs` files. Normal builds leave them out, so they cost nothing at run time.

- Callers must fulfil `requires`. Nothing checks it at run time.
- When a proof or a test with expected bytes fails, the code is wrong until shown otherwise. Do not weaken or remove a contract, a proof or expected bytes to make a check pass. If the rule itself has to change, say so in the pull request.
- When you add or change arithmetic with sizes, bits, offsets or integer ranges, add a contract and a proof for it.
- Keep text, collections and loops over much data out of proofs, because they take Kani too long. Use tests for those.

Run the proofs on Linux or macOS (on Windows, in WSL). All of them take a few minutes and several GB of memory:

```bash
cargo install --locked kani-verifier --version 0.69.0
cargo kani setup
cargo kani -p binscheme
cargo kani -p binscheme --harness take_bits  # only some
```
