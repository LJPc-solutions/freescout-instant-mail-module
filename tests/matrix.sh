#!/bin/bash
# The module on other versions of PHP, FreeScout and the database, in about a minute and a half.
# FREESCOUT_OLD: a git folder with FreeScout 1.8.230, the oldest version we support. FREESCOUT_254: one with 1.8.254.
cd "$(dirname "$0")"; out=$(mktemp -d)
one() { local n=$1 part=$2 what=$3; shift 3
    trap "./lab.sh down $n" EXIT
    export "$@"; { ./lab.sh up $n ${EVERY:-5} && ./takeover.sh $n $part; } >"$out/$what" 2>&1; echo "exit $?" >>"$out/$what"; }
(one m1 basics "PHP 7.4 on Alpine, FreeScout 1.8.230" PHP=php IMAGE=instant-mail-alpine:7.4 FREESCOUT_SOURCE="$FREESCOUT_OLD" OLD=1) &
(one m9 basics "PHP 8.3, FreeScout 1.8.230" FREESCOUT_SOURCE="$FREESCOUT_OLD" OLD=1) &
(one m10 basics "PHP 8.2, FreeScout 1.8.254" PHP=php8.2 FREESCOUT_SOURCE="$FREESCOUT_254" OLD=1) &
(one m11 clash "Slow FreeScout 1.8.254 that fetches as well" PHP=php8.2 FREESCOUT_SOURCE="$FREESCOUT_254" OLD=1 ALWAYS=1 SLOW=1 EVERY=2) &
(one m2 basics "PHP 8.1 on Alpine" PHP=php IMAGE=instant-mail-alpine:8.1) &
(one m3 basics "PHP 8.4" PHP=php8.4) &
(one m4 basics "PostgreSQL" DB=pgsql) &
(one m5 basics "Cron with an empty environment" CRON_ENV="env -i PATH=/usr/bin:/bin") &
(one m6 folders "Folders with accents and spaces" X=1) &
(one m7 update "Update while running" X=1) &
(one m8 owner "State folder of another user" X=1) &
wait
for f in "$out"/*; do echo "== ${f##*/}"; tail -25 "$f"; done
! grep -L "^exit 0" "$out"/* | grep .
