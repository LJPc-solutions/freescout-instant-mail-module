#!/bin/bash
# faults.sh NAME: what goes wrong around the module. Needs a fresh lab that nothing else uses.
cd "$(dirname "$0")"; n=$1; bad=0
dir=storage/app/ljpcinstantmailmodule
check() { if eval "$2" >/dev/null 2>&1; then echo "ok    $1"; else echo "WRONG $1"; bad=1; fi; }
until_ok() { for _ in $(seq $(( $3 * 4 ))); do eval "$2" >/dev/null 2>&1 && { echo "ok    $1"; return; }; sleep 0.25; done; echo "WRONG $1"; bad=1; }
supervise() { ./lab.sh artisan $n ljpcinstantmailmodule:supervise; }
state() { ./lab.sh sh $n "cat $dir/status.json" | python3 -c "import json,sys; print(json.load(sys.stdin)['mailboxes']['$1']['folders']['INBOX']['state'])"; }
pid() { ./lab.sh sh $n "pgrep -f '[i]nstant-mail-.* run'"; }
last() { ./lab.sh sql $n "select value from options where name='fetch_emails_last_successful_run'"; }

./lab.sh sh $n "test -d Modules/LJPcInstantMailModule" || { echo "no lab $n"; exit 2; }
supervise
until_ok "connected" '[ "$(state 1)$(state 2)" = idleidle ]' 10
check "passwords are not in files, logs or process list" '! ./lab.sh sh $n "grep -rl test-password $dir/log $dir/status.json $dir/wanted storage/logs; cat /proc/[0-9]*/cmdline /proc/[0-9]*/environ 2>/dev/null | tr \"\\0\" \"\\n\" | grep -F test-password | grep -v grep"'
check "mail comes in" 'python3 mail.py $n 3 2 1,2 10'

old=$(pid); ./lab.sh sh $n "kill -9 $old"; supervise
check "starts again after a crash" '[ -n "$(pid)" ] && [ "$(pid)" != "$old" ]'
until_ok "connected again" '[ "$(state 1)$(state 2)" = idleidle ]' 10
./lab.sh sh $n "kill -9 $(pid)"; python3 mail.py $n 5 1 1,2 15 >/tmp/$n-down & sleep 3; supervise
check "mail from while it was down comes in at the start" 'wait %1'; cat /tmp/$n-down; rm -f /tmp/$n-down
old=$(pid); ./lab.sh sql $n "update mailboxes set in_port=994 where id=2"; supervise
check "changed mailbox: restarted, one copy" '[ "$(pid | wc -l)" = 1 ] && [ "$(pid)" != "$old" ]'
until_ok "wrong port: disconnected, the other stays connected" '[ "$(state 1)$(state 2)" = idledisconnected ]' 15

# The alert of FreeScout: mailbox 2 is broken, so the time of the last good run may not move.
sleep 1; before=$(last); check "a fetch of the good mailbox works" 'python3 mail.py $n 4 4 1 15'
check "the last good run of FreeScout does not move" '[ "$(last)" = "$before" ]'

cat > /tmp/$n-pw.php <<'P'
<?php chdir('/srv/fs'); require 'vendor/autoload.php'; $app = require 'bootstrap/app.php';
$app->make(Illuminate\Contracts\Console\Kernel::class)->bootstrap();
$m = App\Mailbox::find(2); $m->in_port = 993; $m->in_password = $argv[1]; $m->save();
P
./lab.sh php $n /tmp/$n-pw.php wrong-secret; supervise
until_ok "wrong password: refused, the other stays connected" '[ "$(state 1)$(state 2)" = idlerefused ]' 15
./lab.sh php $n /tmp/$n-pw.php test-password; supervise
until_ok "password set right: connected" '[ "$(state 2)" = idle ]' 15

docker restart -t 1 ms-lab-$n-imap >/dev/null
until_ok "mail server restarted: connected again" '[ "$(state 1)$(state 2)" = idleidle ]' 40
check "mail comes in after that" 'python3 mail.py $n 3 2 1,2 10'

./lab.sh php $n hold.php 6 >/tmp/$n-hold & sleep 1.5; start=$(date +%s)
check "waits for a slow regular fetch" './lab.sh artisan $n ljpcinstantmailmodule:fetch --mailboxes=1 && [ $(( $(date +%s) - start )) -ge 3 ]'
wait; check "and leaves its mutex alone" 'grep -q kept /tmp/$n-hold'; rm -f /tmp/$n-hold

./lab.sh sh $n "echo garbage > $dir/status.json"
until_ok "damaged status file: written again, one copy" '[ "$(state 1)" = idle ] && [ "$(pid | wc -l)" = 1 ]' 35
./lab.sh sh $n "touch -d '10 minutes ago' $dir/wanted"
until_ok "module or cron off: stops by itself" '[ -z "$(pid)" ]' 5
supervise; ./lab.sh sql $n "update mailboxes set in_server=''"; supervise
until_ok "no mailbox to fetch: stops" '[ -z "$(pid)" ]' 5
check "FreeScout log is empty" '! ./lab.sh sh $n "ls storage/logs/laravel*"'
rm -f /tmp/$n-pw.php; exit $bad
