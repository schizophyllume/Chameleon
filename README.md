# Chameleon

An agent harness that's bare bones by default and easy to add to. The plan is in [DESIGN.md](DESIGN.md).

So far there's only a small terminal chat that tests each way of reaching a model.

## Try it
You need [Rust](https://rustup.rs).

```
cargo run --example chat -- claude
cargo run --example chat -- codex
cargo run --example chat -- antigravity
```
These use your own copy of Claude Code, Codex or Antigravity. Install it and sign in there first.

For API providers, resellers and local models, install pi into this folder (needs Node 22.19 or newer):
```
npm install --prefix .engines --ignore-scripts @earendil-works/pi-coding-agent
```
Then:
```
# a local server, such as Ollama
cargo run --example chat -- pi --url http://localhost:11434/v1 --model NAME

# a provider pi knows, with its key in the environment
OPENROUTER_API_KEY=... cargo run --example chat -- pi --provider openrouter --model NAME
```

Add `--model NAME` to pick a model for Claude Code or Codex. `cargo run --example chat -- --help` lists the rest.

## Tests
```
cargo test
```
