<?php

namespace Modules\LJPcInstantMailModule\Console;

use Illuminate\Console\Command;
use Modules\LJPcInstantMailModule\Services\Watcher;

/**
 * Runs every minute from the FreeScout cron: makes sure that the program runs with the current settings.
 */
class Supervise extends Command
{
    protected $signature = 'ljpcinstantmailmodule:supervise';

    protected $description = 'Start the program that watches the mailboxes, or restart it with changed settings';

    public function handle()
    {
        try {
            $this->line('['.date('Y-m-d H:i:s').'] '.Watcher::supervise());
            Watcher::rememberProblem(null);
        } catch (\Throwable $e) {
            // On the settings page as well. Fetching goes on as usual without the program.
            Watcher::rememberProblem($e->getMessage());
            $this->error('['.date('Y-m-d H:i:s').'] '.$e->getMessage());

            return 1;
        }

        return 0;
    }
}
