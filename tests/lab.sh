#!/bin/bash
# A FreeScout with a Dovecot and a database of its own, on a Docker network without internet.
#   lab.sh up NAME [seconds between cron runs, default 60]     lab.sh down NAME
#   lab.sh php NAME FILE    run a PHP file inside FreeScout     lab.sh sql NAME "SELECT ..."
#   lab.sh artisan NAME ...                                     lab.sh sh NAME "..."   as www-data
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
source=${FREESCOUT_SOURCE:-$HOME/Projects/fs-classic-test}
php=${PHP:-php8.3}
what=$1 name=ms-lab-$2; shift 2
app() { docker exec -i -u www-data -w /srv/fs "$name-app" "$@"; }
case $what in
up)
    every=${1:-60}
    docker build -q -t instant-mail-imap "$here/imap-server" >/dev/null
    docker network create --internal "$name" >/dev/null
    [ "${DB:-}" != pgsql ] || docker run -d --name "$name-db" --network "$name" --network-alias db --tmpfs /var/lib/postgresql/data \
        -e POSTGRES_USER=db -e POSTGRES_PASSWORD=db postgres:16.10-alpine >/dev/null
    [ "${DB:-}" = pgsql ] || docker run -d --name "$name-db" --network "$name" --network-alias db --tmpfs /var/lib/mysql \
        -e MARIADB_DATABASE=db -e MARIADB_USER=db -e MARIADB_PASSWORD=db -e MARIADB_ROOT_PASSWORD=db mariadb:10.11 >/dev/null
    docker run -d --name "$name-imap" --network "$name" --network-alias imap.test instant-mail-imap >/dev/null
    docker run -d --init --name "$name-app" --network "$name" --entrypoint sleep "${IMAGE:-ddev/ddev-webserver:v1.25.5}" infinity >/dev/null
    docker exec -u root "$name-app" install -d -o www-data -g www-data /srv/fs
    git -C "$source" archive "${FREESCOUT_REF:-HEAD}" | app tar x
    # Writes down when FreeScout kills a fetch, see Fetch.php.
    app sed -i "s/^\( *\)shell_exec('kill '.implode(' | kill ', \$fetch_command_pids));/\1file_put_contents(storage_path('logs\/killed'), date('H:i:s ').implode(',', \$fetch_command_pids).PHP_EOL, FILE_APPEND);\n&/" app/Console/Kernel.php
    # Older versions of FreeScout have other code there.
    [ -n "${OLD:-}" ] || app grep -q logs/killed app/Console/Kernel.php
    # SLOW=1: time between the check for a duplicate and saving, so that two fetches at once do go wrong.
    [ -z "${SLOW:-}" ] || app sed -i '0,/Mailbox has been mentioned in Bcc or email originates/ s/^ *\/\/ Mailbox has been mentioned in Bcc or email originates.*/usleep(300000);\n&/' app/Console/Commands/FetchEmails.php
    [ -z "${SLOW:-}" ] || app grep -q 'usleep(300000)' app/Console/Commands/FetchEmails.php
    app tee .env >/dev/null <<ENV
APP_URL="http://localhost:8000"
APP_KEY=base64:$(head -c 32 /dev/urandom | base64)
DB_CONNECTION=${DB:-mysql}
DB_HOST=db
DB_PORT=$([ "${DB:-}" = pgsql ] && echo 5432 || echo 3306)
DB_DATABASE=db
DB_USERNAME=db
DB_PASSWORD=db
APP_ENV=production
APP_DEBUG=false
APP_TIMEZONE=Europe/Amsterdam
MAIL_DRIVER=log
ENV
    [ "${DB:-}" != pgsql ] || until docker exec "$name-db" psql -h 127.0.0.1 -U db -c 'select 1' >/dev/null 2>&1; do sleep 0.3; done
    [ "${DB:-}" = pgsql ] || until docker exec "$name-db" mariadb -udb -pdb db -e 'select 1' >/dev/null 2>&1; do sleep 0.3; done
    app $php artisan migrate --force >/dev/null
    app $php artisan freescout:create-user --role=admin --firstName=Test --lastName=Admin \
        --email=admin@example.test --password=lab-password >/dev/null
    docker cp -q "$here/seed.php" "$name-app:/srv/seed.php"
    app $php /srv/seed.php
    "$0" install "${name#ms-lab-}"
    if [ "${DB:-}" = pgsql ]; then docker exec -i "$name-db" psql -q -U db <<'SQL'
create table arrivals (message_id varchar(255), at timestamptz);
create function arrive() returns trigger language plpgsql as 'begin insert into arrivals values (new.message_id, clock_timestamp()); return new; end';
create trigger arrived after insert on threads for each row execute function arrive();
create function unix_timestamp(timestamptz) returns numeric language sql as 'select extract(epoch from $1)';
SQL
    else docker exec "$name-db" mariadb -udb -pdb db -e "create table arrivals (message_id varchar(255), at datetime(6));
        create trigger arrived after insert on threads for each row insert into arrivals values (new.message_id, now(6))" 2>/dev/null ||
    docker exec "$name-db" mariadb -uroot -pdb db -e "create table if not exists arrivals (message_id varchar(255), at datetime(6));
        create trigger arrived after insert on threads for each row insert into arrivals values (new.message_id, now(6))"; fi
    docker exec -d -u www-data "$name-app" sh -c "while true; do ${CRON_ENV:-} \$(command -v $php) /srv/fs/artisan schedule:run >> /srv/fs/storage/logs/cron.log 2>&1 & sleep $every; done"
    ;;
install)
    docker exec -u root "$name-app" rm -rf /srv/fs/Modules/LJPcInstantMailModule
    tar c -C "$here/.." --transform "s,^\.,LJPcInstantMailModule," --exclude=./.git --exclude=./program --exclude=./tests --exclude=./dist . | docker exec -i -u www-data -w /srv/fs/Modules "$name-app" tar x
    # NOLOCK=1: the control, to see that the test finds what goes wrong without the mutex.
    [ -z "${NOLOCK:-}" ] || app sed -i 's/while (!$this->acquire())/while (false)/' Modules/LJPcInstantMailModule/Console/Fetch.php
    # ALWAYS=1: the cron never leaves the fetching to the program, so that both fetch all the time.
    [ -z "${ALWAYS:-}" ] || app sed -i 's/return $recent \&\& /return false \&\& /' Modules/LJPcInstantMailModule/Services/Watcher.php
    [ -z "${ALWAYS:-}" ] || app grep -q 'return false && ' Modules/LJPcInstantMailModule/Services/Watcher.php
    # As after unpacking a zip.
    app sh -c 'chmod 644 Modules/LJPcInstantMailModule/bin/*'
    # NOMODULE=1: FreeScout as it is.
    [ -z "${NOMODULE:-}" ] || exit 0
    app $php -r 'require "vendor/autoload.php"; $a = require "bootstrap/app.php"; $a->make(Illuminate\Contracts\Console\Kernel::class)->bootstrap(); App\Module::setActive("ljpcinstantmailmodule", true);'
    app $php artisan freescout:module-install ljpcinstantmailmodule | tail -2
    ;;
php) docker cp -q "$1" "$name-app:/srv/run.php"; app $php /srv/run.php "${@:2}" ;;
sql) if docker exec "$name-db" sh -c 'command -v psql' >/dev/null; then docker exec "$name-db" psql -U db -At -F "$(printf '\t')" -c "$1"; exit; fi
    docker exec "$name-db" mariadb -udb -pdb db -N -e "$1" ;;
artisan) app $php artisan "$@" ;;
sh) app sh -c "$1" ;;
ip) docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$name-$1" ;;
down)
    docker rm -f "$name-app" "$name-imap" "$name-db" >/dev/null 2>&1 || true
    docker network rm "$name" >/dev/null
    ;;
esac
