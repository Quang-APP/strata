#!/bin/sh
# usage: vitals_cost.sh <binary>   CPU time per thread with the vitals screen open.
"$1" & P=$!; sleep 2; xdotool search --name '^Strata$' windowactivate 2>/dev/null; sleep 0.5; xdotool key 2; sleep 3
snap() { for t in /proc/$P/task/*; do echo "$(cat $t/comm | tr ' ' _) $(awk '{print $14+$15}' $t/stat)"; done | awk '{s[substr($1,1,8)]+=$2} END{for(k in s) print k, s[k]}' | sort; }
snap > /tmp/v0; sleep 8; snap > /tmp/v1; join /tmp/v0 /tmp/v1 | awk '{printf "%s %.1f%% of a core\n", $1, ($3-$2)/8}' | sort -k2 -rn | head -6
import -window root /tmp/v.png; grep VmRSS /proc/$P/status; kill $P
