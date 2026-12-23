<?php

namespace Modules\LJPcInstantMailModule\Providers;

use Illuminate\Support\ServiceProvider;
use Modules\LJPcInstantMailModule\Console\Fetch;
use Modules\LJPcInstantMailModule\Console\Supervise;
use Modules\LJPcInstantMailModule\Services\Watcher;

class LJPcInstantMailModuleServiceProvider extends ServiceProvider
{
    protected $defer = false;

    public function boot()
    {
        $this->loadViewsFrom(__DIR__.'/../Resources/views', Watcher::ALIAS);
        $this->commands([Fetch::class, Supervise::class]);
        $this->hooks();
    }

    public function hooks()
    {
        \Eventy::addFilter('schedule', function ($schedule) {
            foreach ($schedule->events() as $event) {
                if (strpos((string) $event->command, 'freescout:fetch-emails') !== false) {
                    $event->skip(function () {
                        return Watcher::skipsRegularFetch();
                    });
                }
            }
            $schedule->command('ljpcinstantmailmodule:supervise')->everyMinute();

            return $schedule;
        });

        \Eventy::addFilter('settings.sections', function ($sections) {
            $sections[Watcher::ALIAS] = ['title' => __('Instant Mail'), 'icon' => 'flash', 'order' => 350];

            return $sections;
        }, 15);

        \Eventy::addFilter('settings.section_settings', function ($settings, $section) {
            // There is nothing to set, but without settings FreeScout does not show the page.
            return $section === Watcher::ALIAS ? [Watcher::OPTION_PROBLEM => ''] : $settings;
        }, 20, 2);

        \Eventy::addFilter('settings.section_params', function ($params, $section) {
            if ($section === Watcher::ALIAS) {
                $params['template_vars'] = Watcher::page();
            }

            return $params;
        }, 20, 2);

        \Eventy::addFilter('settings.view', function ($view, $section) {
            return $section === Watcher::ALIAS ? Watcher::ALIAS.'::settings' : $view;
        }, 20, 2);
    }

    public function register()
    {
        $this->loadJsonTranslationsFrom(__DIR__.'/../Resources/lang');
    }

    public function provides()
    {
        return [];
    }
}
