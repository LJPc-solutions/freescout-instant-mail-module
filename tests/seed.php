<?php
// Mailboxes box1 to box6 on the test server.
chdir('/srv/fs');
require '/srv/fs/vendor/autoload.php';
$app = require '/srv/fs/bootstrap/app.php';
$app->make(Illuminate\Contracts\Console\Kernel::class)->bootstrap();
foreach (range(1, 6) as $n) {
    $mailbox = new App\Mailbox();
    $mailbox->name = "Box $n";
    $mailbox->email = "box$n@example.test";
    $mailbox->in_protocol = App\Mailbox::IN_PROTOCOL_IMAP;
    $mailbox->in_server = 'imap.test';
    $mailbox->in_port = 993;
    $mailbox->in_encryption = App\Mailbox::IN_ENCRYPTION_SSL;
    $mailbox->in_validate_cert = false;
    $mailbox->in_username = "box$n@example.test";
    $mailbox->in_password = 'test-password';
    $mailbox->save();
}
