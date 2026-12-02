#!/usr/bin/env bash
# Types each command, then runs it, for the recording.
export PATH="$(dirname "$0")/bin:$PATH"
export ATTESTMR_DATA_DIR="$(dirname "$0")/data"
cd "$1" || exit 1
type_cmd() {
  printf '\033[1;32m$\033[0m '
  for ((i = 0; i < ${#1}; i++)); do printf '%s' "${1:i:1}"; sleep 0.03; done
  printf '\n'
  sleep 0.4
  eval "$1"
  sleep 2.2
}
clear
type_cmd "git log --oneline --all --graph --decorate"
type_cmd "pytest -q 2>&1 | tail -1   # on agent/cheating: the tests pass"
type_cmd "attestmr check --head agent/honest"
sleep 1
clear
type_cmd "attestmr check --head agent/cheating"
sleep 4
