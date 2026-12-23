<div class="margin-top margin-bottom">
    @if ($fallback === null)
        <div class="alert alert-success"><i class="glyphicon glyphicon-flash"></i> <strong>{{ __('Instant') }}</strong><br>{{ __('New mail comes in within seconds. As an extra check FreeScout fetches all mailboxes every :minutes minutes.', ['minutes' => $sweep]) }}</div>
    @else
        <div class="alert alert-warning"><i class="glyphicon glyphicon-time"></i> <strong>{{ __('Regular fetching') }}</strong><br>{{ __('FreeScout now also fetches the mail itself, as without this module. This stops by itself when all mailboxes are connected.') }}<br>{{ $fallback }}</div>
    @endif

    @if ($problem !== '')
        <div class="alert alert-danger">{{ __('The program that watches the mailboxes cannot be started. The module tries again every minute.') }}<br>{{ $problem }}</div>
    @endif

    <table class="table">
        <thead>
            <tr>
                <th>{{ __('Mailbox') }}</th>
                <th>{{ __('Status') }}</th>
                <th>{{ __('Last instant fetch') }}</th>
            </tr>
        </thead>
        <tbody>
            @foreach ($rows as $row)
                <tr>
                    <td>{{ $row['name'] }} <span class="text-help">{{ $row['email'] }}</span></td>
                    <td>
                        @if ($row['unsupported'] !== null)
                            <span class="text-help"><i class="glyphicon glyphicon-minus-sign"></i> {{ $row['unsupported'] }}</span>
                        @else
                            <span class="{{ $row['state']['class'] }}"><i class="glyphicon glyphicon-{{ $row['state']['icon'] }}"></i> {{ $row['state']['text'] }}</span>
                            @if ($row['state']['error'])
                                <br><small class="text-help">{{ $row['state']['error'] }}</small>
                            @endif
                        @endif
                    </td>
                    <td>@if ($row['last']){{ App\User::dateFormat(Illuminate\Support\Carbon::createFromTimestamp($row['last'])) }}@endif</td>
                </tr>
            @endforeach
        </tbody>
    </table>
</div>
