#!/bin/bash
# Everything against FreeScout, in about 2 minutes: 12 labs next to each other.
cd "$(dirname "$0")"; out=$(mktemp -d)
trap 'for n in a b c d e f g h i j k l; do ./lab.sh down $n; done' EXIT
./lab.sh up a 60 >$out/up-a 2>&1 & ALWAYS=1 ./lab.sh up b 2 >$out/up-b 2>&1 & NOMODULE=1 ./lab.sh up c 2 >$out/up-c 2>&1 & ./lab.sh up d 3600 >$out/up-d 2>&1 &
ALWAYS=1 SLOW=1 ./lab.sh up e 2 >$out/up-e 2>&1 & ALWAYS=1 SLOW=1 NOLOCK=1 ./lab.sh up f 2 >$out/up-f 2>&1 &
NOMODULE=1 ./lab.sh up g 60 >$out/up-g 2>&1 & for n in h i j k l; do ./lab.sh up $n 5 >$out/up-$n 2>&1 & done
for _ in 1 2 3 4 5 6 7 8 9 10 11 12; do wait -n || { cat $out/up-*; exit 1; }; done
# Nothing to set: the cron starts the program.
for n in a b e f; do for _ in $(seq 75); do ./lab.sh sh $n 'grep -c Idle storage/app/ljpcinstantmailmodule/log' 2>/dev/null | grep -q '^6' && continue 2; sleep 1; done; echo "lab $n: not connected"; exit 1; done
r() { local o=$1; shift; "$@" >"$out/$o" 2>&1; echo "exit $?" >>"$out/$o"; }
r "1 with the module, cron every minute" python3 mail.py a 400 60 1,2,3,4,5,6 20 &
r "2 without the module, cron every minute" python3 mail.py g 80 60 1,2,3,4,5,6 75 &
r "3 with the module, cron every 2 seconds" python3 mail.py b 400 60 1,2,3,4,5,6 40 &
r "4 without the module, cron every 2 seconds" python3 mail.py c 400 60 1,2,3,4,5,6 40 &
r "5 slow FreeScout, cron every 2 seconds" python3 mail.py e 100 50 1,2,3,4,5,6 50 &
CLASH=1 r "6 the same without the mutex, has to clash" python3 mail.py f 100 50 1,2,3,4,5,6 50 &
r "7 faults" ./faults.sh d &
r "8 who fetches, normal" ./takeover.sh h normal &
r "8 who fetches, program gone" ./takeover.sh i stopped &
r "8 who fetches, program hangs" ./takeover.sh j hangs &
r "8 who fetches, one mailbox broken" ./takeover.sh k mailboxes &
r "8 who fetches, module off and on" ./takeover.sh l switched &
wait
for f in $out/[0-9]*; do echo "== ${f##*/}"; cat "$f"; done
for n in a b c d e f g h i j k l; do echo "lab $n: $(./lab.sh sh $n 'cat storage/logs/killed 2>/dev/null | wc -l') fetches killed by FreeScout, logs: $(./lab.sh sh $n 'ls storage/logs | grep laravel')"; done
./lab.sh sh b 'grep -vE "Idle|Connecting" storage/app/ljpcinstantmailmodule/log'
! grep -L "^exit 0" $out/[0-9]* | grep .
