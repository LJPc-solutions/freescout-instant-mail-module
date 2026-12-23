#!/bin/bash
# takeover.sh NAME PART: who fetches, the program or the cron. Needs a fresh lab per part, with a cron every 5 seconds.
cd "$(dirname "$0")"; n=$1; bad=0
dir=storage/app/ljpcinstantmailmodule; bin=Modules/LJPcInstantMailModule/bin
check() { if eval "$2" >/dev/null 2>&1; then echo "ok    $1"; else echo "WRONG $1"; bad=1; fi; }
until_ok() { for _ in $(seq $(( $3 * 2 ))); do eval "$2" >/dev/null 2>&1 && { echo "ok    $1"; return; }; sleep 0.5; done; echo "WRONG $1"; bad=1; }
option() { ./lab.sh sql $n "select value from options where name='$1'"; }
pid() { ./lab.sh sh $n "pgrep -f '[i]nstant-mail-.* run'"; }
# FreeScout writes this at the start of every regular fetch, and our own fetch does not.
regular() { local a; a=$(option fetch_emails_last_run); sleep 12; [ "$(option fetch_emails_last_run)" != "$a" ]; }
quiet() { ! regular; }
module() { ./lab.sh sql $n "update modules set active=$1 where alias='ljpcinstantmailmodule'"; ./lab.sh artisan $n freescout:clear-cache >/dev/null; }

until_ok "starts and connects by itself" '[ "$(./lab.sh sh $n "grep -o idle $dir/status.json | wc -l")" = 6 ]' 40
sleep 6
normal() {
check "the cron leaves the fetching to the program" quiet
check "mail comes in" 'python3 mail.py $n 20 10 1,2,3,4,5,6 10'
./lab.sh sql $n "update options set value=unix_timestamp()-660 where name='fetch_emails_last_successful_run'"
until_ok "a regular fetch now and then" '[ "$(option fetch_emails_last_successful_run)" -gt $(( $(date +%s) - 60 )) ]' 15
sleep 6; check "just one" quiet

}
stopped() {
./lab.sh sh $n "mv $bin /tmp/bin && rm $dir/instant-mail-*; kill -9 $(pid)"
check "program gone for good: the cron fetches" regular
check "and mail comes in" 'python3 mail.py $n 10 5 1,2,3 20'
check "the reason is on the page" 'option ljpcinstantmailmodule.problem | grep missing'
./lab.sh sh $n "mv /tmp/bin $bin"
until_ok "program back" '[ -n "$(pid)" ]' 15
sleep 8; check "the cron leaves it to the program again" quiet

}
hangs() {
old=$(pid); ./lab.sh sh $n "kill -STOP $old"
until_ok "program hangs: replaced" '[ -n "$(pid)" ] && [ "$(pid)" != "$old" ]' 110

}
mailboxes() {
./lab.sh sql $n "update mailboxes set in_port=994 where id=2"; sleep 8
check "a mailbox without connection: the cron fetches" regular
./lab.sh sql $n "update mailboxes set in_port=143, in_encryption=4 where id=2"; sleep 8
check "a mailbox that the program can't watch: the cron fetches" regular
check "the others are still instant" '[ "$(./lab.sh sh $n "grep -o idle $dir/status.json | wc -l")" = 5 ]'
./lab.sh sql $n "update mailboxes set in_port=993, in_encryption=2 where id=2"; sleep 12
check "all well: the cron leaves it to the program" quiet

}
switched() {
module 0; check "module off: the cron fetches" regular
module 1; sleep 12; check "module on: the program again" quiet
}
# On another PHP, database or FreeScout.
basics() {
check "the cron leaves the fetching to the program" quiet
check "mail comes in, also bursts" 'python3 mail.py $n 60 10 1,2,3,4,5,6 20'
check "no fetch failed" '! ./lab.sh sh $n "grep failed $dir/log"'
check "still left to the program" quiet
}
# Both fetch all the time and a fetch is slow: the mutex has to keep them apart. For a lab with ALWAYS=1 SLOW=1.
clash() {
check "never two fetches at once" 'python3 mail.py $n 60 35 1,2,3,4,5,6 40'
}
folders() {
./lab.sh ip $n imap >/dev/null
docker exec ms-lab-$n-imap doveadm mailbox create -u box2@example.test "Café & thee" 'Sales team'
./lab.sh sql $n "update mailboxes set in_imap_folders='[\"INBOX\",\"Caf\\\\u00e9 & thee\",\"Sales team\"]' where id=2"
until_ok "all folders connected" '[ "$(./lab.sh sh $n "grep -o idle $dir/status.json | wc -l")" = 8 ]' 25
sleep 6; check "the cron leaves the fetching to the program" quiet
for f in "Café & thee" 'Sales team'; do
printf 'From: a@example.com\r\nTo: box2@example.test\r\nSubject: folder\r\nMessage-ID: <%s@example.com>\r\nDate: %s\r\n\r\nHi\r\n' "$(date +%N)" "$(date -R)" |
    docker exec -i ms-lab-$n-imap doveadm save -u box2@example.test -m "$f"
done
until_ok "mail in both folders comes in" '[ "$(./lab.sh sql $n "select count(*) from arrivals where message_id like \"%@example.com\"")" = 2 ]' 8
}
update() {
old=$(pid); ./lab.sh sh $n "printf x >> $bin/instant-mail-$(uname -m)"
until_ok "module updated: the new program runs" '[ -n "$(pid)" ] && [ "$(pid)" != "$old" ]' 20
check "one copy, the old file is gone" '[ "$(pid | wc -l)" = 1 ] && [ "$(./lab.sh sh $n "ls $dir/instant-mail-* | wc -l")" = 1 ]'
sleep 8; check "the cron leaves the fetching to the program" quiet
check "mail comes in" 'python3 mail.py $n 10 5 1,2,3 15'
}
# The state folder belongs to another user, for example after a command as root.
owner() {
docker exec -u root ms-lab-$n-app sh -c "chown -R root:root /srv/fs/$dir && kill $(pid)"
sleep 8; check "no access to the state folder: the cron fetches" regular
check "and mail comes in" 'python3 mail.py $n 10 5 1,2,3 20'
docker exec -u root ms-lab-$n-app chown -R www-data /srv/fs/$dir
until_ok "access again: the program runs" '[ -n "$(pid)" ]' 20
sleep 8; check "the cron leaves the fetching to the program" quiet
}
$2
# Right after switching off, the program and a cron round that is on its way still ask for our commands.
check "FreeScout log is empty" '! ./lab.sh sh $n "cat storage/logs/laravel*" 2>/dev/null | grep "\.ERROR" | grep -v "no commands defined in the .ljpcinstantmailmodule. namespace"'
[ $bad = 0 ] || ./lab.sh sh $n "grep -h '\.ERROR' storage/logs/laravel* | cut -c1-400 | head; tail -5 storage/logs/fetch-emails.log; tail $dir/log"
exit $bad
