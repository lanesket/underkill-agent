check:
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked
    python3 tests/terminal.py

install:
    cargo install --locked --path .

# Physical lines, including imports and blank lines
size:
    @cargo fmt --check
    @wc -l src/*.rs

bench:
    cargo build --release --locked
    python3 tests/bench.py

# Grade an existing patch without a model
replay issue patch:
    PATCH={{quote(patch)}} bash benchmarks/run.sh {{quote(issue)}} Replay

# Generate and grade a new patch (billable)
eval model issue:
    cargo build --locked --release --example measure --bin underkill
    bash benchmarks/run.sh {{quote(issue)}} Verified -m {{quote(model)}}
