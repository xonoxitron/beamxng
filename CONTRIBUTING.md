# Contributing to BeamXNG

Thank you for considering contributing to BeamXNG! 🛸

## Code of Conduct

Be respectful, inclusive, and constructive. We're building something awesome together.

## Getting Started

1. Fork the repository
2. Clone your fork: `git clone https://github.com/xonoxitron/beamxng.git`
3. Create a branch: `git checkout -b feature/amazing-feature`
4. Make your changes
5. Test thoroughly
6. Commit: `git commit -m 'Add amazing feature'`
7. Push: `git push origin feature/amazing-feature`
8. Open a Pull Request

## Development Setup

### Prerequisites
- Latest stable Rust (install from https://rustup.rs)
- Git

### Build
```bash
cargo build
```

### Run in Development
```bash
cargo run
```

### Run Tests
```bash
cargo test
```

### Format Code
```bash
cargo fmt
```

### Lint
```bash
cargo clippy
```

## Project Structure

```
beamxng/
├── src/
│   ├── main.rs          # Entry point and server setup
│   ├── config.rs        # Configuration management
│   ├── instance.rs      # Instance discovery and health checking
│   └── proxy.rs         # Request proxying logic
├── Cargo.toml           # Dependencies
└── README.md
```

## Coding Standards

### Rust Style
- Follow standard Rust naming conventions
- Use `rustfmt` for formatting
- Address all `clippy` warnings
- Add documentation comments for public APIs

### Performance Goals
- Binary size: <10MB
- Memory usage: <20MB under load
- Response time: <500ms average

### Code Quality
- Write clear, maintainable code
- Add comments for complex logic
- Keep functions focused and small
- Use descriptive variable names

## Testing

### Unit Tests
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_feature() {
        // Test implementation
    }
}
```

### Integration Tests
```bash
# Start BeamXNG
cargo run &

# Test endpoints
curl http://localhost:8080/health
curl "http://localhost:8080/search?q=test&format=json"
```

## Feature Requests

Have an idea? Open an issue with:
- Clear description
- Use case
- Expected behavior
- Why it's valuable

## Bug Reports

Found a bug? Open an issue with:
- Description of the problem
- Steps to reproduce
- Expected vs actual behavior
- Environment (OS, Rust version)
- Logs if applicable

## Pull Request Process

1. Update README.md if needed
2. Update EXAMPLES.md for new features
3. Ensure all tests pass
4. Update CHANGELOG.md
5. Request review

## Areas for Contribution

### High Priority
- [ ] Windows binary testing
- [ ] macOS binary testing
- [ ] Additional load balancing strategies
- [ ] Metrics and monitoring
- [ ] Rate limiting per instance

### Medium Priority
- [ ] Configuration file support
- [ ] Instance caching improvements
- [ ] Graceful shutdown
- [ ] Better error messages
- [ ] Performance benchmarks

### Low Priority
- [ ] Web UI for monitoring
- [ ] Instance scoring algorithm
- [ ] Custom instance list support
- [ ] Prometheus metrics export

## Release Process

1. Update version in Cargo.toml
2. Update CHANGELOG.md
3. Create git tag: `git tag -a v0.1.0 -m "Release 0.1.0"`
4. Push tag: `git push origin v0.1.0`
5. GitHub Actions builds binaries
6. Create GitHub release

## Community

- GitHub Issues: Bug reports and feature requests
- GitHub Discussions: Questions and ideas
- Pull Requests: Code contributions

## License

By contributing, you agree that your contributions will be licensed under the MIT License.

---

Thank you for making BeamXNG better! 🚀
