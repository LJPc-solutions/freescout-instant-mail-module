<?php
// hold.php SECONDS: acts like a slow regular fetch that holds the mutex.
chdir('/srv/fs');
require '/srv/fs/vendor/autoload.php';
$app = require '/srv/fs/bootstrap/app.php';
$app->make(Illuminate\Contracts\Console\Kernel::class)->bootstrap();
$mutex = Cache::get('fetch_mutex_name');
Cache::put($mutex, true, 30);
cli_set_process_title('artisan freescout:fetch-emails --identifier='.Helper::getWorkerIdentifier('freescout:fetch-emails'));
sleep((int) $argv[1]);
echo Cache::get($mutex) === true ? "kept\n" : "LOST\n";
cli_set_process_title('done');
Cache::forget($mutex);
