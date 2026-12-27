#!/bin/sh
# usage: measure.sh <binary> [seconds]   Start time (needs a build with STRATA_TRACE) and memory.
# Runs it on the current display with the current HOME, then stops it.
bin=$1; wait=${2:-6}
STRATA_TRACE=1 "$bin" 2>/tmp/strata-trace & pid=$!
sleep "$wait"
cat /tmp/strata-trace
grep -E 'VmRSS|RssAnon|RssFile|RssShmem|Threads' /proc/$pid/status
awk '/^Pss:/{p+=$2} /^Private_/{u+=$2} END{print "PSS:", p, "kB   private:", u, "kB"}' /proc/$pid/smaps
t0=$(awk '{print $14+$15}' /proc/$pid/stat); sleep 4; t1=$(awk '{print $14+$15}' /proc/$pid/stat)
echo "idle CPU: $(( (t1 - t0) * 100 / (4 * $(getconf CLK_TCK)) ))% of one core over 4 s"
awk '/^[0-9a-f]+-/{n=$6} /^Rss:/{r[n]+=$2} END{for(k in r) if (r[k]>900) print r[k]" kB "k}' /proc/$pid/smaps | sort -rn | head -14
kill $pid
