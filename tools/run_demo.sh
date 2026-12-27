#!/bin/sh
# Starts the fast build on the demo home, stopping an earlier one. For local testing.
[ -f /tmp/strata.pid ] && kill "$(cat /tmp/strata.pid)" 2>/dev/null
sleep 0.3
HOME=${DEMO:-/home/user/demo/quang} "${BIN:-target/fast/strata}" 2>/tmp/strata.err &
echo $! > /tmp/strata.pid
