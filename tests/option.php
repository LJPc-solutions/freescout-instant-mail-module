<?php
// option.php NAME JSON: set an option.   option.php NAME: show it.
chdir('/srv/fs');
require '/srv/fs/vendor/autoload.php';
$app = require '/srv/fs/bootstrap/app.php';
$app->make(Illuminate\Contracts\Console\Kernel::class)->bootstrap();
if (isset($argv[2])) {
    App\Option::set($argv[1], json_decode($argv[2], true));
}
echo json_encode(App\Option::get($argv[1], null, true, false)), "\n";
