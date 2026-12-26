# Code of others that lives here

`crates/nb-attest` uses these packages to check the hardware that a private model runs on. Both have the MIT licence, which is in their folders.

| Folder | From | What is different |
| --- | --- | --- |
| `dcap-qvl` | [dcap-qvl 0.7.1](https://crates.io/crates/dcap-qvl/0.7.1) by Phala. It checks the proofs of Intel processors. | Only `Cargo.toml`. It builds a plain Rust library, because the original also builds a C library and that only works with its `std` feature. This feature would change how all of NB Code writes JSON (`serde_json/preserve_order`). Its tests and samples aren't here. |
| `nearai-inference-sdk` | [nearai/inference-sdk](https://github.com/nearai/inference-sdk) at `73eaee3173a29602d32ca3af5e8ce04355d3fc30`. It checks the proofs of AMD processors. | Only the folders `snp` and `dstack` are here, unchanged. `rs/Cargo.toml` and `rs/src/lib.rs` are ours. |

To update one, copy its new files over these and make the same change again. Then run `cargo test -p nb-attest` and `cargo test --manifest-path third_party/nearai-inference-sdk/rs/Cargo.toml`.
