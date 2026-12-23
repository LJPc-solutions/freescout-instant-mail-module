<?php

namespace Modules\LJPcInstantMailModule\Services;

use App\Mailbox;
use App\Option;

/**
 * Runs the program instant-mail (source: program/crates/instant-mail), which holds the IMAP connections.
 *
 * The program stops by itself when the file "wanted" holds another hash than its own or is older than 5 minutes. So
 * it also stops when the module or the cron is switched off.
 */
class Watcher
{
    const ALIAS = 'ljpcinstantmailmodule';
    const OPTION_PROBLEM = self::ALIAS.'.problem';

    const LOG_MAX_BYTES = 1048576;

    /** The program writes its status at least every 30 seconds. */
    const STATUS_MAX_AGE = 90;

    /** Seconds that a fetch may be on its way before FreeScout fetches by itself again. */
    const FETCH_MAX_WAIT = 180;

    /** Minutes between the regular fetches while the program does the work. */
    const SWEEP_MINUTES = 10;

    /**
     * Called every minute.
     *
     * @return string what was done
     */
    public static function supervise()
    {
        $dir = self::directory();
        $config = self::config();
        if (!$config['mailboxes']) {
            @unlink($dir.'/wanted');

            return 'No mailboxes to watch.';
        }

        $binary = self::binary();
        self::write($dir.'/wanted', $config['hash']);

        $log = $dir.'/log';
        if (is_file($log) && filesize($log) > self::LOG_MAX_BYTES) {
            // The program appends, so it just goes on at the start.
            self::write($log, '');
        }

        if (self::isRunning()) {
            if (!self::reports()) {
                self::kill();
            } elseif ((self::status()['hash'] ?? '') === $config['hash']) {
                return 'Running.';
            }
        }
        // A program with other settings sees the new hash within a second.
        self::waitFor(function () {
            return !self::isRunning();
        }, 'The program with the old settings does not stop.');

        self::start($binary, $config, $log);

        return 'Started for '.count($config['mailboxes']).' mailboxes.';
    }

    /**
     * Why FreeScout has to fetch by itself, or null when the program does that for all mailboxes. Then a regular fetch
     * every SWEEP_MINUTES is enough. It also picks up what gives no signal, such as mail marked as unread again.
     *
     * Every doubt counts as a reason.
     */
    public static function fallbackReason()
    {
        try {
            if (!self::isRunning() || !self::reports()) {
                return __('The program that watches the mailboxes does not run.');
            }
            $status = self::status();
            foreach (Mailbox::orderBy('name')->get() as $mailbox) {
                if (!self::isFetched($mailbox)) {
                    continue;
                }
                $reason = self::unsupported($mailbox);
                if ($reason === null) {
                    $state = self::state($status['mailboxes'][$mailbox->id] ?? null);
                    $reason = $state['works'] ? null : $state['text'];
                }
                if ($reason !== null) {
                    return $mailbox->name.': '.$reason;
                }
            }
            if (!empty($status['waiting_since']) && $status['waiting_since'] < time() - self::FETCH_MAX_WAIT) {
                return __('A fetch takes too long.');
            }
        } catch (\Throwable $e) {
            return $e->getMessage();
        }

        return null;
    }

    /**
     * Called by the scheduler, right before the regular fetch.
     */
    public static function skipsRegularFetch()
    {
        $period = (int) (Option::get('alert_fetch_period') ?: self::SWEEP_MINUTES);
        // FreeScout raises its alert when the last good run is older than that period.
        $seconds = max(1, min(self::SWEEP_MINUTES, $period)) * 60;
        // The cron does not start at the same second every time.
        $recent = (int) Option::get('fetch_emails_last_successful_run', 0, true, false) > time() - $seconds + 30;

        return $recent && self::fallbackReason() === null;
    }

    private static function reports()
    {
        return (self::status()['updated'] ?? 0) > time() - self::STATUS_MAX_AGE;
    }

    /** For a program that hangs. It holds the lock, so the process ID in there is its own. */
    private static function kill()
    {
        $pid = (int) file_get_contents(self::directory().'/lock');
        if ($pid < 2 || !function_exists('shell_exec')) {
            throw new \RuntimeException('The program does not respond and cannot be stopped.');
        }
        shell_exec('kill -9 '.$pid);
    }

    private static function start($binary, array $config, $log)
    {
        if (!function_exists('proc_open')) {
            throw new \RuntimeException('PHP function proc_open() is disabled.');
        }
        $command = escapeshellarg($binary).' run '.escapeshellarg(dirname($binary));
        $process = proc_open('exec '.$command, [
            0 => ['pipe', 'r'],
            1 => ['file', $log, 'a'],
            2 => ['file', $log, 'a'],
        ], $pipes, '/');
        if (!is_resource($process)) {
            throw new \RuntimeException('The program cannot be started.');
        }
        // Passwords go through the pipe only.
        fwrite($pipes[0], self::json($config));
        fclose($pipes[0]);

        self::waitFor(function () use ($process, $config) {
            if ((self::status()['hash'] ?? '') === $config['hash'] && self::isRunning()) {
                return true;
            }
            if (!proc_get_status($process)['running']) {
                throw new \RuntimeException('The program stopped right away: '.self::lastLogLine());
            }

            return false;
        }, 'The program does not come up: '.self::lastLogLine());
        // No proc_close(): that waits until the program ends.
    }

    private static function waitFor(callable $done, $problem)
    {
        for ($i = 0; $i < 100; $i++) {
            if ($done()) {
                return;
            }
            usleep(100000);
        }
        throw new \RuntimeException($problem);
    }

    private static function config()
    {
        $mailboxes = [];
        foreach (Mailbox::orderBy('id')->get() as $mailbox) {
            if (!self::isFetched($mailbox) || self::unsupported($mailbox) !== null) {
                continue;
            }
            $mailboxes[] = [
                'id'       => (int) $mailbox->id,
                'host'     => trim($mailbox->in_server),
                'port'     => (int) $mailbox->in_port,
                'security' => self::security($mailbox),
                'username' => (string) $mailbox->in_username,
                'password' => (string) $mailbox->in_password,
                'folders'  => array_values(array_map([self::class, 'imapName'], $mailbox->getInImapFolders())),
            ];
        }

        $config = [
            'fetch' => [PHP_BINARY, base_path('artisan'), 'ljpcinstantmailmodule:fetch'],
            // FreeScout kills a fetch after this time as well. This is for a fetch that hangs before it starts.
            'fetch_timeout' => (self::maxFetchMinutes() + 2) * 60,
            'mailboxes'     => $mailboxes,
        ];
        // The hash is on disk: with the key of FreeScout it tells nothing about the passwords.
        $config['hash'] = hash_hmac('sha256', self::json($config).md5_file(self::source()), (string) config('app.key'));

        return $config;
    }

    /** After this time FreeScout kills a fetch. Older versions have it as a constant instead of a setting. */
    public static function maxFetchMinutes()
    {
        $constant = \App\Console\Kernel::class.'::FETCH_MAX_EXECUTION_TIME';

        return (int) config('app.fetch_max_execution_time') ?: (defined($constant) ? (int) constant($constant) : 30);
    }

    /** The name of a folder as the mail server knows it, see getImapFolder() in App\Misc\Mail. */
    private static function imapName($folder)
    {
        return mb_convert_encoding((string) $folder, 'UTF7-IMAP', 'UTF-8');
    }

    private static function json(array $config)
    {
        $json = json_encode($config);
        if ($json === false) {
            throw new \RuntimeException('The settings of a mailbox hold characters that are not UTF-8.');
        }

        return $json;
    }

    private static function security(Mailbox $mailbox)
    {
        if ((int) $mailbox->in_encryption === Mailbox::IN_ENCRYPTION_NONE) {
            return 'plain';
        }

        return $mailbox->in_validate_cert ? 'tls' : 'tls_unverified';
    }

    /** The mailboxes that FreeScout fetches, see FetchEmails. */
    private static function isFetched(Mailbox $mailbox)
    {
        return $mailbox->isActive() && $mailbox->isInActive();
    }

    /**
     * Why a mailbox can't be watched, or null when it can.
     */
    public static function unsupported(Mailbox $mailbox)
    {
        if ((int) $mailbox->in_protocol !== Mailbox::IN_PROTOCOL_IMAP) {
            return __('Only possible with IMAP');
        }
        if ($mailbox->oauthEnabled()) {
            return __('Not possible yet with a Microsoft or Google sign-in');
        }
        if (!in_array((int) $mailbox->in_encryption, [Mailbox::IN_ENCRYPTION_NONE, Mailbox::IN_ENCRYPTION_SSL, Mailbox::IN_ENCRYPTION_TLS], true)) {
            return __('Not possible yet with StartTLS');
        }

        return null;
    }

    /**
     * The program for this machine, copied out of the module: an update can't replace a file that is running, and the
     * zip of a module does not keep the permission to execute.
     */
    private static function binary()
    {
        $source = self::source();
        $target = self::directory().'/instant-mail-'.md5_file($source);
        if (!is_file($target)) {
            $new = $target.'.new';
            if (!copy($source, $new) || !chmod($new, 0700) || !rename($new, $target)) {
                throw new \RuntimeException('The program cannot be copied to '.dirname($target).'.');
            }
            foreach (glob(self::directory().'/instant-mail-*') as $file) {
                if ($file !== $target) {
                    unlink($file);
                }
            }
        }

        return $target;
    }

    /** The program for this machine as it is in the module. */
    private static function source()
    {
        $machine = php_uname('m');
        $names = ['x86_64' => 'x86_64', 'amd64' => 'x86_64', 'aarch64' => 'aarch64', 'arm64' => 'aarch64'];
        if (PHP_OS !== 'Linux' || !isset($names[$machine])) {
            throw new \RuntimeException('There is no program for this system ('.PHP_OS.' '.$machine.'), only for Linux on x86_64 and ARM64.');
        }
        $source = __DIR__.'/../bin/instant-mail-'.$names[$machine];
        if (!is_file($source)) {
            throw new \RuntimeException('The file bin/'.basename($source).' is missing in the module.');
        }

        return $source;
    }

    private static function directory()
    {
        $dir = storage_path('app/'.self::ALIAS);
        if (!is_dir($dir) && !@mkdir($dir, 0700, true) && !is_dir($dir)) {
            throw new \RuntimeException('The folder '.$dir.' cannot be made.');
        }

        return $dir;
    }

    private static function write($file, $content)
    {
        if (file_put_contents($file, $content) === false) {
            throw new \RuntimeException('Cannot write '.$file.'.');
        }
    }

    private static function isRunning()
    {
        $file = fopen(self::directory().'/lock', 'c');
        if (!$file) {
            throw new \RuntimeException('Cannot open the lock file.');
        }
        // Shared: the program locks exclusively, and two of these checks at once must not take each other for it.
        $free = flock($file, LOCK_SH | LOCK_NB);
        fclose($file);

        return !$free;
    }

    /** What the program wrote last, or an empty array. */
    private static function status()
    {
        $status = json_decode((string) @file_get_contents(storage_path('app/'.self::ALIAS.'/status.json')), true);

        return is_array($status) ? $status : [];
    }

    private static function lastLogLine()
    {
        $lines = @file(storage_path('app/'.self::ALIAS.'/log'), FILE_IGNORE_NEW_LINES | FILE_SKIP_EMPTY_LINES);

        return $lines ? end($lines) : 'no message';
    }

    public static function rememberProblem($problem)
    {
        if ((string) Option::get(self::OPTION_PROBLEM, '') !== (string) $problem) {
            Option::set(self::OPTION_PROBLEM, (string) $problem);
        }
    }

    /**
     * The variables of the settings page.
     */
    public static function page()
    {
        $status = self::status();
        $alive = self::reports();
        $rows = [];
        foreach (Mailbox::orderBy('name')->get() as $mailbox) {
            $unsupported = self::unsupported($mailbox);
            $fetched = self::isFetched($mailbox);
            $report = $alive ? ($status['mailboxes'][$mailbox->id] ?? null) : null;
            $rows[] = [
                'name'        => $mailbox->name,
                'email'       => $mailbox->email,
                'unsupported' => $fetched ? $unsupported : __('Fetching is not set up'),
                'state'       => $fetched && $unsupported === null ? self::state($report) : null,
                'last'        => $report['fetch']['last'] ?? null,
            ];
        }

        return [
            'rows'     => $rows,
            'fallback' => self::fallbackReason(),
            'problem'  => (string) Option::get(self::OPTION_PROBLEM, ''),
            'sweep'    => self::SWEEP_MINUTES,
        ];
    }

    /**
     * The worst state of the folders of a mailbox: color, icon, text and details.
     */
    private static function state($report)
    {
        if (!$report || empty($report['folders'])) {
            return ['class' => 'text-help', 'icon' => 'time', 'text' => __('Starting, this takes up to a minute'), 'error' => null, 'works' => false];
        }
        $states = [
            'refused'      => ['class' => 'text-danger', 'icon' => 'ban-circle', 'text' => __('Password refused')],
            'disconnected' => ['class' => 'text-warning', 'icon' => 'refresh', 'text' => __('Connection lost, trying again')],
            'connecting'   => ['class' => 'text-help', 'icon' => 'time', 'text' => __('Connecting')],
            'polling'      => ['class' => 'text-success', 'icon' => 'ok', 'text' => __('Connected, looks every 30 seconds')],
            'idle'         => ['class' => 'text-success', 'icon' => 'ok', 'text' => __('Connected')],
        ];
        foreach ($states as $name => $state) {
            foreach ($report['folders'] as $folder => $details) {
                if ($details['state'] === $name) {
                    $error = $details['error'] ? mb_convert_encoding($folder, 'UTF-8', 'UTF7-IMAP').': '.$details['error'] : null;
                    $works = in_array($name, ['idle', 'polling'], true);
                    if ($works && !empty($report['fetch']['error'])) {
                        return ['class' => 'text-warning', 'icon' => 'warning-sign', 'text' => __('Connected, but the last fetch failed'), 'error' => $report['fetch']['error'], 'works' => false];
                    }

                    return $state + ['error' => $error, 'works' => $works];
                }
            }
        }

        return ['class' => 'text-help', 'icon' => 'question-sign', 'text' => __('Unknown'), 'error' => null, 'works' => false];
    }
}
