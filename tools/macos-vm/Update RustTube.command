#!/bin/bash
set -eu
cd "$(dirname "$0")"
exec /usr/bin/ruby ./update-dev.rb "$@"
