# Instant mail module for FreeScout

FreeScout looks for new mail once a minute. With this module new mail is in FreeScout within seconds. It keeps a connection to your mailboxes open with IMAP IDLE, the way a mail app on your phone does, and lets FreeScout fetch a mailbox the moment something arrives.

In our tests, with 400 messages in a minute, half of them were in FreeScout within 1.1 seconds and the slowest took 3.3 seconds. Without the module half of the messages took longer than 31 seconds, and the slowest 57.

<a href="https://www.buymeacoffee.com/Lars-" target="_blank"><img src="https://cdn.buymeacoffee.com/buttons/v2/default-orange.png" alt="Buy Me A Coffee" height="60" style="height: 60px !important;width: 217px !important;" ></a>

## Installation

1. Download `latest.zip` from the [latest release](https://github.com/LJPc-solutions/freescout-instant-mail-module/releases/latest).
2. Unzip it in the `Modules` folder of FreeScout. This gives you `Modules/LJPcInstantMailModule`.
3. Activate the module on the Modules page.

There is nothing to set. Within a minute the module watches all mailboxes, and mailboxes you add later as well. Manage > Settings > Instant Mail shows the state of each mailbox.

## Requirements

- FreeScout 1.8.230 or later on Linux, x86_64 or ARM64.
- A server where the FreeScout cron may leave a program running. On shared hosting that is often not allowed.
- The PHP functions `proc_open`, `shell_exec` and `cli_set_process_title` on the command line.
- Mailboxes with IMAP and a password. Mailboxes with POP3, StartTLS or a Microsoft or Google sign-in can't be watched yet. If you have one of those, the other mailboxes are still instant and FreeScout keeps fetching all of them every minute.

## What happens when something goes wrong

FreeScout itself still fetches and saves all mail. The module only tells it when.

While all mailboxes are connected, the regular fetch every minute is skipped and runs once every 10 minutes as an extra check. As soon as a mailbox loses its connection, a fetch fails or the program stops, FreeScout goes back to fetching every minute until everything works again. The "problems fetching" alert of FreeScout keeps working.

If you deactivate the module, the program stops by itself within 5 minutes and FreeScout fetches every minute, as before.

## How it works

The FreeScout cron starts a small program and checks every minute that it runs with the current settings. The program holds one connection per folder, opens folders read only and looks which messages are new. It never reads or changes a message.

An instant fetch uses the same lock as the regular fetch of FreeScout, so the two never run at the same time. Passwords go from FreeScout to the program over a pipe, never to a file or the command line. The program only connects to your own mail servers.

Its log is `storage/app/ljpcinstantmailmodule/log`. It holds connections and errors, no mail content.

## Building it yourself

The release contains the program for both processors, built by GitHub Actions from the source in `program`. To build it on your own machine you need Docker:

```
program/build.sh
```

The tests need Docker as well. `cargo test` in `program` runs the program against a real Dovecot. `tests/all.sh` and `tests/matrix.sh` run the module in complete FreeScout installations, on several versions of PHP, FreeScout and the database.

## Updating

When there is a new version, FreeScout shows an update button for the module on the Modules page.

## License

AGPL-3.0, the same as FreeScout. The program contains open source packages with their own licenses, see [THIRD-PARTY.md](THIRD-PARTY.md).

## Custom software

Interested in a custom FreeScout module or anything else? Please let us know via [info@ljpc.nl](mailto:info@ljpc.nl?subject=Instant%20mail%20module) or [www.ljpc.solutions](https://ljpc.solutions).
