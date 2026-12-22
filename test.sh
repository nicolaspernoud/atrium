#!/bin/bash

set -e

WD="$(
  cd "$(dirname "$0")" || exit
  pwd -P
)"
cd "${WD}"/backend || exit

cargo clippy --fix --allow-dirty -- --deny warnings
cargo test --release

cd "${WD}" || exit