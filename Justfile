target_dir := env("TARGET_DIR", "target")
dist_dir := env("DIST_DIR", "dist")
windows_target := "x86_64-pc-windows-gnu"
linux_target := "x86_64-unknown-linux-gnu"

name := `cargo metadata --format-version 1 --no-deps 2>/dev/null | jq -r '.packages[0].name'`

set dotenv-load

default:
    @just --list

# development

dev *args:
    cargo run -- {{args}}

clean:
    cargo clean
    cargo clean --target-dir "{{target_dir}}"
    rm -rf {{dist_dir}}

check:
    cargo check --target {{windows_target}}
    cargo check --target {{linux_target}}

lint:
    cargo clippy --target {{windows_target}} -- -W clippy::pedantic
    cargo clippy --target {{linux_target}} -- -W clippy::pedantic

fmt:
    cargo fmt

test:
    cargo test

ci: check lint test
    cargo fmt -- --check
    @echo "All CI checks passed"

pre-commit: fmt lint test
    @echo "Ready to commit"

# versioning

bump $level="patch":
    #!/usr/bin/env bash
    set -euo pipefail
    case "$level" in
        major|minor|patch) ;;
        *) echo "level must be major, minor or patch" >&2; exit 1 ;;
    esac
    old=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
    if [[ ! "$old" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo "expected a major.minor.patch version, got $old" >&2
        exit 1
    fi
    IFS=. read -r major minor patch <<< "$old"
    case "$level" in
        major) new="$((10#$major + 1)).0.0" ;;
        minor) new="$major.$((10#$minor + 1)).0" ;;
        patch) new="$major.$minor.$((10#$patch + 1))" ;;
    esac
    sed -i "0,/^version = \".*\"/s//version = \"$new\"/" Cargo.toml
    cargo update --workspace --offline
    echo "Bumped $old -> $new. Review both Cargo files and commit with your release notes."

bump-patch: (bump "patch")

bump-minor: (bump "minor")

bump-major: (bump "major")

# builds - dev

build:
    cargo build

build-win: _ensure-dist
    cargo build --target {{windows_target}} --target-dir "{{target_dir}}"
    cp "{{target_dir}}/{{windows_target}}/debug/{{name}}.exe" "{{dist_dir}}/debug/{{name}}-windows-x86_64-debug.exe"

build-linux: _ensure-dist
    cargo build --target {{linux_target}} --target-dir "{{target_dir}}"
    cp "{{target_dir}}/{{linux_target}}/debug/{{name}}" "{{dist_dir}}/debug/{{name}}-linux-x86_64-debug"

# builds - release

_ensure-dist:
    mkdir -p "{{dist_dir}}/debug"
    mkdir -p "{{dist_dir}}/release"

dist-win: _ensure-dist
    cargo build --target {{windows_target}} --target-dir "{{target_dir}}" --release
    cp "{{target_dir}}/{{windows_target}}/release/{{name}}.exe" "{{dist_dir}}/release/{{name}}-windows-x86_64.exe"
    @echo "Built: {{dist_dir}}/{{name}}-windows-x86_64.exe"

dist-linux: _ensure-dist
    cargo build --target {{linux_target}} --target-dir "{{target_dir}}" --release
    cp "{{target_dir}}/{{linux_target}}/release/{{name}}" "{{dist_dir}}/release/{{name}}-linux-x86_64"
    @echo "Built: {{dist_dir}}/{{name}}-linux-x86_64"

dist: dist-win dist-linux
    cd "{{dist_dir}}/release" && sha256sum {{name}}-windows-x86_64.exe > {{name}}-windows-x86_64.exe.sha256
    cd "{{dist_dir}}/release" && sha256sum {{name}}-linux-x86_64 > {{name}}-linux-x86_64.sha256
    @echo "Generated checksums:"
    @echo "  {{dist_dir}}/release/{{name}}-windows-x86_64.exe.sha256"
    @echo "  {{dist_dir}}/release/{{name}}-linux-x86_64.sha256"
    @echo "Release builds completed in {{dist_dir}}/release"
