<?php

namespace Modules\LJPcInstantMailModule\Console;

use App\Option;
use Illuminate\Console\Command;
use Modules\LJPcInstantMailModule\Services\Watcher;

/**
 * Fetches some mailboxes right now, never at the same time as the regular fetch of FreeScout.
 *
 * Two fetches at once can both save the same message. FreeScout prevents that with a mutex in the cache, held by the
 * scheduler. App\Console\Kernel guards that mutex on every artisan call:
 * - a process with the fetch identifier on its command line, but no mutex: the process is killed;
 * - a mutex, but no process with the identifier: the mutex is removed.
 * So we take the same mutex and show the identifier exactly as long as we hold it.
 */
class Fetch extends Command
{
    /** EX_TEMPFAIL. The program tries again. */
    const BUSY = 75;

    /** FreeScout would not see this fetch. The program knows what these two mean. */
    const NO_MUTEX = 3;
    const NO_TITLE = 4;

    const WAIT_SECONDS = 60;

    /**
     * Time for an artisan call that looked just before us to finish what it does to the mutex. It goes through the
     * process list twice, so on a busy server we wait longer: this many times what that list takes us.
     */
    const SETTLE_MICROSECONDS = 100000;
    const SETTLE_SCANS = 10;

    /** FreeScout raises its "problems fetching" alert on these: a fetch of one mailbox must not hide a broken other. */
    const RUN_OPTIONS = ['fetch_emails_last_run', 'fetch_emails_last_successful_run'];

    protected $signature = 'ljpcinstantmailmodule:fetch {--mailboxes= : Mailbox IDs, separated by commas}';

    protected $description = 'Fetch the given mailboxes now, when no other fetch is running';

    private $mutex;
    private $identifier;
    private $token;
    private $succeeded = false;
    private $invisible = false;

    public function handle()
    {
        $ids = array_filter(array_map('intval', explode(',', (string) $this->option('mailboxes'))), function ($id) {
            return $id > 0;
        });
        if (!$ids) {
            // Without IDs FreeScout would fetch all mailboxes.
            $this->error('Give at least one mailbox ID.');

            return 2;
        }

        $this->mutex = (string) \Cache::get('fetch_mutex_name');
        if ($this->mutex === '') {
            return self::NO_MUTEX;
        }
        $this->identifier = \Helper::getWorkerIdentifier('freescout:fetch-emails');
        // The console sets this to 80, and then "ps aux" of FreeScout before 1.8.255 cuts off the identifier.
        putenv('COLUMNS');

        $give_up = time() + self::WAIT_SECONDS;
        while (!$this->acquire()) {
            if ($this->invisible) {
                return self::NO_TITLE;
            }
            if (time() >= $give_up) {
                return self::BUSY;
            }
            usleep(200000);
        }

        try {
            $this->fetch($ids);
        } finally {
            $this->release();
        }

        return $this->succeeded ? 0 : 1;
    }

    private function fetch(array $ids)
    {
        $started = time();
        Option::saving(function ($option) {
            if (!in_array($option->name, self::RUN_OPTIONS, true)) {
                return null;
            }
            if ($option->name === 'fetch_emails_last_successful_run') {
                $this->succeeded = true;
            }

            return false;
        });

        \Artisan::call('freescout:fetch-emails', [
            '--mailboxes' => implode(',', $ids),
            '--unseen'    => (int) config('app.fetch_unseen'),
        ]);

        // FreeScout does not save a value that stays the same, when the regular fetch ended this very second.
        if ((int) Option::get('fetch_emails_last_successful_run', 0, true, false) >= $started) {
            $this->succeeded = true;
        }
    }

    private function acquire()
    {
        if (\Cache::has($this->mutex) || $this->otherFetchRuns()) {
            return false;
        }
        $minutes = Watcher::maxFetchMinutes();
        $token = uniqid('ljpcinstantmail', true);
        if (!\Cache::add($this->mutex, $token, $minutes)) {
            return false;
        }
        $this->token = $token;
        $this->title('artisan freescout:fetch-emails --identifier='.$this->identifier.' (instant mail)');
        $scan = microtime(true);
        $visible = in_array(getmypid(), \Helper::getRunningProcesses($this->identifier));
        $scan = (int) ((microtime(true) - $scan) * 1000000);
        if (!$visible) {
            $this->release();
            $this->invisible = true;

            return false;
        }

        // The file cache does not add atomically, and an artisan call that looked before the title was there can
        // still remove the mutex.
        usleep(max(self::SETTLE_MICROSECONDS, self::SETTLE_SCANS * $scan));
        if ($this->otherFetchRuns()) {
            // Without a mutex the next artisan call would kill that fetch halfway a message. The scheduler removes it
            // when that fetch is done.
            \Cache::put($this->mutex, true, $minutes);
            $this->title('artisan ljpcinstantmailmodule:fetch');

            return false;
        }
        if (\Cache::get($this->mutex) !== $token) {
            $this->title('artisan ljpcinstantmailmodule:fetch');

            return false;
        }

        return true;
    }

    private function release()
    {
        // In this order: an identifier without a mutex gets us killed.
        $this->title('artisan ljpcinstantmailmodule:fetch');
        if (\Cache::get($this->mutex) === $this->token) {
            \Cache::forget($this->mutex);
        }
    }

    private function otherFetchRuns()
    {
        return (bool) array_diff(\Helper::getRunningProcesses($this->identifier), [getmypid()]);
    }

    private function title($title)
    {
        if (function_exists('cli_set_process_title')) {
            // A failure shows in the check of acquire().
            @cli_set_process_title($title);
        }
    }
}
