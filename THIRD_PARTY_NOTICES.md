# Third-Party Notices

`ctxbuf` itself is licensed under the MIT License (`LICENSE`). It incorporates
and adapts ideas and components from the following open-source projects:

- **xerj** (`v1.0.0-rc.105`) — <https://github.com/xerj-org/xerj>
  - License: **Apache License, Version 2.0**
  - Adapted components:
    - Heterogeneous non-code extractors (`src/extract/sniff.rs`, `src/extract/logs.rs`, `src/extract/jsonl.rs`, `src/extract/csv_x.rs`, `src/extract/html_table.rs`, adapted from `xerj-autoindex`)
    - Zero-hit closest-path and per-family skip diagnostics (`src/zero_hits.rs`, adapted from `xerj-autoindex`)
    - `Sq8` / AVX2 vector scoring patterns (`src/semantic.rs`, adapted from `xerj-vector`)
  - Apache 2.0 license text: <https://www.apache.org/licenses/LICENSE-2.0>

All bundled Rust crate dependencies retain their respective licenses as declared
in `Cargo.toml` / `Cargo.lock`.
