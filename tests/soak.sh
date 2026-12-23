#!/bin/bash
# soak.sh NAME HOURS: a fresh lab with a normal cron, mail all day, and every 10 minutes a crash or an emptied cache.
cd "$(dirname "$0")"; n=$1; hours=$2; seconds=$(( hours * 3600 ))
trap 'kill $breaker 2>/dev/null; ./lab.sh down $n' EXIT
./lab.sh up $n 60 || exit 1
sleep 70
( while sleep 600; do
    ./lab.sh sh $n 'ps -o rss=,etime= -p $(cat storage/app/ljpcinstantmailmodule/lock) | sed "s/^/memory KB, age: /"; pkill -9 -f "[i]nstant-mail-.* run"'
    sleep 600; ./lab.sh artisan $n freescout:clear-cache >/dev/null; done ) & breaker=$!
python3 mail.py $n $(( seconds / 20 )) $seconds 1,2,3,4,5,6 90; echo "exit $?"
./lab.sh sh $n 'ls storage/logs; cat storage/logs/killed 2>/dev/null | wc -l; grep -c "failed\|killed" storage/app/ljpcinstantmailmodule/log'
