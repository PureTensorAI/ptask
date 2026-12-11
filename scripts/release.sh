#!/usr/bin/env bash
# Tag + push helper. Runs the standard release verification, then tags the
# current commit, pushes the tag to the canonical GitHub remote (which runs
# `.github/workflows/release.yml` on the self-hosted tensor-core runner and
# publishes the GitHub Release), then syncs the sovereign Gitea mirror: it
# pushes `main` and then the tag to Gitea. Gitea does not auto-mirror this
# repo (is_mirror=0); a 15-min ff-only reconciler (git-mirror-sync.timer)
# would catch up eventually, but a release must not wait on it. Pushing
# `main` before the tag guarantees Gitea's main is current when the tag
# fires `.gitea/workflows/release.yml`, so its "tag is on main" verify step
# passes deterministically (the mirror-lag race PT-3352 fixed). The binaries
# differ: GitHub's x86_64 build runs on tensor-core (glibc 2.39 floor),
# Gitea's on ubuntu-22.04 (glibc 2.35 floor).
#
# Usage: scripts/release.sh v0.10.0
set -euo pipefail

if [[ "${1:-}" == "" ]]; then
    echo "usage: $0 v<X>.<Y>.<Z>" >&2
    exit 64
fi
TAG=$1

# 1. Sanity: working tree clean, on main.
if [[ -n "$(git status --porcelain)" ]]; then
    echo "release: working tree dirty, aborting" >&2
    git status --short >&2
    exit 1
fi
BRANCH=$(git rev-parse --abbrev-ref HEAD)
if [[ "$BRANCH" != "main" ]]; then
    echo "release: not on main (on $BRANCH), aborting" >&2
    exit 1
fi

# 2. Version + Cargo gates.
echo "release: version + lockfile coherence"
PTASK_RELEASE_TAG="$TAG" bash scripts/ci-version-check.sh
echo "release: generated CLI artifacts"
bash scripts/generated-artifacts.sh --check
echo "release: cargo fmt --check"
cargo fmt --all -- --check
echo "release: cargo clippy"
cargo clippy --workspace --all-targets -- -D warnings
echo "release: cargo clippy (production native-ml feature)"
cargo clippy -p ptask-cli --all-targets --features native-ml -- -D warnings
echo "release: cargo test"
cargo test --workspace --locked --quiet
echo "release: cargo test (native-ml)"
cargo test -p ptask-distill --features native-ml --locked --quiet
echo "release: production feature wiring"
bash scripts/ci-production-build-check.sh
echo "release: production binary build"
cargo build --release --bin pt --features native-ml --locked

# 3. Tag + push to the canonical forge (GitHub), then sync the sovereign
#    Gitea mirror. Order matters: `main` to Gitea first, then the tag, so
#    Gitea's main is current when the tag fires .gitea/workflows/release.yml
#    (whose verify step checks the tag is an ancestor of origin/main).
echo "release: tagging $TAG"
git tag -a "$TAG" -m "Release $TAG"
echo "release: push origin (canonical GitHub)"
git push origin "$TAG"
echo "release: sync Gitea mirror (main, then tag)"
if ! git push gitea main; then
    echo "release: ERROR: push of main to Gitea failed. The GitHub release is published, but the Gitea mirror is not synced and its release will not trigger." >&2
    echo "         Recover: git push gitea main && git push gitea $TAG  (or wait for git-mirror-sync.timer, ~15 min)" >&2
    exit 1
fi
if ! git push gitea "$TAG"; then
    echo "release: ERROR: push of the tag to Gitea failed (main is synced). The Gitea release will not be triggered." >&2
    echo "         Recover: git push gitea $TAG" >&2
    exit 1
fi

cat <<EOF

Release $TAG tagged + pushed to GitHub and synced to Gitea. Both forges
build and publish the same per-arch asset names (each with a .sha256):
    GitHub:  https://github.com/puretensor/ptask/releases/tag/$TAG
    Gitea:   http://100.92.245.5:3002/puretensor/ptask/releases/tag/$TAG

EOF
