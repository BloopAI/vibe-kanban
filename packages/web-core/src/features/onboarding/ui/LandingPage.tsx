import {
  forwardRef,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import type { IconProps } from '@phosphor-icons/react';
import {
  BirdIcon,
  BookOpenIcon,
  CheckIcon,
  CowIcon,
  DeviceMobileIcon,
  GithubLogoIcon,
  type Icon,
  MusicNoteIcon,
  MusicNotesIcon,
  SpeakerHighIcon,
  SpeakerXIcon,
  WarningIcon,
  WaveformIcon,
} from '@phosphor-icons/react';
import { usePostHog } from 'posthog-js/react';
import { useTranslation } from 'react-i18next';
import { siDiscord } from 'simple-icons';
import {
  BaseCodingAgent,
  type EditorConfig,
  EditorType,
  SoundFile,
  ThemeMode,
} from 'shared/types';
import { useUserSystem } from '@/shared/hooks/useUserSystem';
import { useCloudAvailable } from '@/shared/hooks/useCloudAvailability';
import { useTheme } from '@/shared/hooks/useTheme';
import { AgentIcon, getAgentName } from '@/shared/components/AgentIcon';
import { IdeIcon } from '@/shared/components/IdeIcon';
import { getIdeName } from '@/shared/lib/ideName';
import { cn, playSound } from '@/shared/lib/utils';
import { isTauriApp } from '@/shared/lib/platform';
import { useAppNavigation } from '@/shared/hooks/useAppNavigation';
import { PrimaryButton } from '@vibe/ui/components/PrimaryButton';

type SoundOption = {
  value: SoundFile;
  labelKey: string;
  icon: Icon;
};

const SOUND_OPTIONS: SoundOption[] = [
  {
    value: SoundFile.ABSTRACT_SOUND1,
    labelKey: 'onboardingLanding.soundOptions.abstract1',
    icon: WaveformIcon,
  },
  {
    value: SoundFile.ABSTRACT_SOUND2,
    labelKey: 'onboardingLanding.soundOptions.abstract2',
    icon: MusicNoteIcon,
  },
  {
    value: SoundFile.ABSTRACT_SOUND3,
    labelKey: 'onboardingLanding.soundOptions.abstract3',
    icon: MusicNotesIcon,
  },
  {
    value: SoundFile.ABSTRACT_SOUND4,
    labelKey: 'onboardingLanding.soundOptions.abstract4',
    icon: SpeakerHighIcon,
  },
  {
    value: SoundFile.COW_MOOING,
    labelKey: 'onboardingLanding.soundOptions.cowMooing',
    icon: CowIcon,
  },
  {
    value: SoundFile.PHONE_VIBRATION,
    labelKey: 'onboardingLanding.soundOptions.phoneVibration',
    icon: DeviceMobileIcon,
  },
  {
    value: SoundFile.ROOSTER,
    labelKey: 'onboardingLanding.soundOptions.rooster',
    icon: BirdIcon,
  },
];

const AGENT_PRIORITY: BaseCodingAgent[] = [
  'CLAUDE_CODE',
  'CODEX',
  'OPENCODE',
  'GEMINI',
];

const DiscordIcon: Icon = forwardRef<SVGSVGElement, IconProps>(
  ({ className, color = 'currentColor' }, ref) => (
    <svg
      ref={ref}
      className={className}
      viewBox="0 0 24 24"
      fill={color}
      aria-hidden="true"
    >
      <path d={siDiscord.path} />
    </svg>
  )
);
DiscordIcon.displayName = 'DiscordIcon';

const SOCIAL_LINKS = [
  {
    label: 'Discord',
    href: 'https://discord.gg/AC4nwVtJM3',
    icon: DiscordIcon,
  },
  {
    label: 'GitHub',
    href: 'https://github.com/BloopAI/vibe-kanban',
    icon: GithubLogoIcon,
  },
  {
    label: 'Docs',
    href: 'https://www.vibekanban.com/docs',
    icon: BookOpenIcon,
  },
];

const REMOTE_ONBOARDING_EVENTS = {
  STAGE_VIEWED: 'remote_onboarding_ui_stage_viewed',
  STAGE_SUBMITTED: 'remote_onboarding_ui_stage_submitted',
  STAGE_COMPLETED: 'remote_onboarding_ui_stage_completed',
  STAGE_FAILED: 'remote_onboarding_ui_stage_failed',
} as const;

function randomDefaultSoundFile(): SoundFile {
  const randomIndex = Math.floor(Math.random() * SOUND_OPTIONS.length);
  return SOUND_OPTIONS[randomIndex]?.value ?? SoundFile.COW_MOOING;
}

function resolveTheme(theme: ThemeMode): 'light' | 'dark' {
  if (theme === ThemeMode.SYSTEM) {
    return window.matchMedia('(prefers-color-scheme: dark)').matches
      ? 'dark'
      : 'light';
  }
  return theme === ThemeMode.DARK ? 'dark' : 'light';
}

export function LandingPage() {
  const { t } = useTranslation('common');
  const appNavigation = useAppNavigation();
  const { theme } = useTheme();
  const { config, profiles, updateAndSaveConfig, loading } = useUserSystem();
  const cloudAvailable = useCloudAvailable();
  const posthog = usePostHog();

  const [initialized, setInitialized] = useState(false);
  const [saving, setSaving] = useState(false);
  const [selectedAgent, setSelectedAgent] =
    useState<BaseCodingAgent>('CLAUDE_CODE');
  const [editorType, setEditorType] = useState<EditorType>(EditorType.VS_CODE);
  const [customCommand, setCustomCommand] = useState('');
  const [soundEnabled, setSoundEnabled] = useState(true);
  const [soundFile, setSoundFile] = useState<SoundFile>(randomDefaultSoundFile);
  const hasTrackedStageViewRef = useRef(false);
  const hasRedirectedToRootRef = useRef(false);

  const trackRemoteOnboardingEvent = useCallback(
    (eventName: string, properties: Record<string, unknown> = {}) => {
      posthog?.capture(eventName, {
        ...properties,
        flow: 'remote_onboarding_ui',
        source: 'frontend',
      });
    },
    [posthog]
  );

  const logoSrc =
    resolveTheme(theme) === 'dark'
      ? '/vibe-kanban-logo-dark.svg'
      : '/vibe-kanban-logo.svg';

  useEffect(() => {
    if (!config || initialized) return;

    setSelectedAgent(config.executor_profile.executor);
    setEditorType(config.editor.editor_type);
    setCustomCommand(config.editor.custom_command || '');
    setInitialized(true);
  }, [config, initialized]);

  useEffect(() => {
    if (!config || !initialized || hasTrackedStageViewRef.current) return;

    trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.STAGE_VIEWED, {
      stage: 'landing',
    });
    hasTrackedStageViewRef.current = true;
  }, [config, initialized, trackRemoteOnboardingEvent]);

  useEffect(() => {
    if (
      !config?.remote_onboarding_acknowledged ||
      hasRedirectedToRootRef.current
    ) {
      return;
    }

    hasRedirectedToRootRef.current = true;
    appNavigation.goToRoot({ replace: true });
  }, [appNavigation, config?.remote_onboarding_acknowledged]);

  const executorOptions = useMemo(() => {
    const available = Object.keys(profiles ?? {});
    const prioritized = AGENT_PRIORITY.filter((a) => available.includes(a));
    const rest = available
      .filter((a) => !AGENT_PRIORITY.includes(a))
      .sort((a, b) => getAgentName(a).localeCompare(getAgentName(b)));
    return [...prioritized, ...rest];
  }, [profiles]);

  const editorOptions = useMemo(() => Object.values(EditorType), []);

  const previewSound = async (value: SoundFile) => {
    try {
      await playSound(`/api/sounds/${value}`);
    } catch (err) {
      console.error('Failed to play sound:', err);
    }
  };

  const openExternalLink = (url: string) => {
    window.open(url, '_blank', 'noopener,noreferrer');
  };

  const handleSoundSelect = (value: SoundFile) => {
    setSoundEnabled(true);
    setSoundFile(value);
    void previewSound(value);
  };

  const isCustomEditorValid =
    editorType !== EditorType.CUSTOM || customCommand.trim() !== '';
  const canContinue = !saving && isCustomEditorValid;

  const handleContinue = async () => {
    if (!config || !canContinue) return;

    const editorConfig: EditorConfig = {
      editor_type: editorType,
      custom_command:
        editorType === EditorType.CUSTOM ? customCommand.trim() : null,
      remote_ssh_host: null,
      remote_ssh_user: null,
      auto_install_extension: true,
    };

    trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.STAGE_SUBMITTED, {
      stage: 'landing',
      method: 'continue',
      selected_agent: selectedAgent,
      editor_type: editorType,
      custom_editor_command_set:
        editorType === EditorType.CUSTOM && customCommand.trim() !== '',
      sound_enabled: soundEnabled,
      sound_file: soundEnabled ? soundFile : null,
    });

    // Without a cloud there is no sign-in step, so this finishes onboarding.
    // Navigate from here rather than through the redirect-to-root effect.
    const finishesOnboarding = !cloudAvailable;
    if (finishesOnboarding) {
      hasRedirectedToRootRef.current = true;
    }

    setSaving(true);
    const success = await updateAndSaveConfig({
      ...(finishesOnboarding ? { remote_onboarding_acknowledged: true } : {}),
      onboarding_acknowledged: true,
      disclaimer_acknowledged: true,
      executor_profile: {
        executor: selectedAgent,
        variant: null,
      },
      editor: editorConfig,
      notifications: {
        ...config.notifications,
        sound_enabled: soundEnabled,
        sound_file: soundFile,
      },
    });
    setSaving(false);

    if (success) {
      trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.STAGE_COMPLETED, {
        stage: 'landing',
        destination: finishesOnboarding
          ? '/workspaces/create'
          : '/onboarding/sign-in',
      });
      if (finishesOnboarding) {
        appNavigation.goToWorkspacesCreate({ replace: true });
      } else {
        appNavigation.goToOnboardingSignIn({
          replace: true,
        });
      }
      return;
    }

    if (finishesOnboarding) {
      hasRedirectedToRootRef.current = false;
    }

    trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.STAGE_FAILED, {
      stage: 'landing',
      reason: 'config_save_failed',
    });
  };

  if (loading || !config || !initialized) {
    return (
      <div className="h-screen bg-primary flex items-center justify-center">
        <p className="text-low">{t('states.loading')}</p>
      </div>
    );
  }

  if (config.remote_onboarding_acknowledged) {
    return null;
  }

  return (
    <div className="h-screen bg-primary flex items-center justify-center p-double">
      {isTauriApp() && (
        <div
          data-tauri-drag-region
          className="fixed inset-x-0 top-0 h-10 z-10"
        />
      )}
      <div className="flex max-h-full w-full max-w-5xl flex-col rounded-sm border border-border bg-secondary">
        {/* Header */}
        <header className="shrink-0 space-y-base p-double pb-base">
          <div className="flex items-center justify-between">
            <img src={logoSrc} alt="Vibe Kanban" className="h-8 w-auto logo" />
            <div className="flex flex-wrap items-center gap-2">
              {SOCIAL_LINKS.map((link) => (
                <PrimaryButton
                  key={link.label}
                  value={link.label}
                  variant="tertiary"
                  actionIcon={link.icon}
                  onClick={() => openExternalLink(link.href)}
                />
              ))}
            </div>
          </div>
          <div className="rounded-sm border border-brand bg-brand/20 p-base">
            <div className="flex items-start gap-base">
              <WarningIcon
                className="size-icon-sm text-brand shrink-0 mt-[2px]"
                weight="fill"
              />
              <p className="text-sm text-normal">
                {t('onboardingLanding.safetyNotice.beforeFlags')}{' '}
                <code>--dangerously-skip-permissions</code> /{' '}
                <code>--yolo</code>{' '}
                {t('onboardingLanding.safetyNotice.afterFlags')}{' '}
                <a
                  href="https://www.vibekanban.com/docs/getting-started#safety-notice"
                  target="_blank"
                  rel="noopener noreferrer"
                  className="text-brand hover:underline"
                >
                  {t('onboardingLanding.safetyNotice.learnMore')}
                </a>
                .
              </p>
            </div>
          </div>
        </header>

        {/* 3-column grid */}
        <div className="min-h-0 flex-1 overflow-y-auto px-double pb-double">
          <div className="grid grid-cols-3 gap-double">
            {/* Column 1: Coding Agent */}
            <section className="space-y-half">
              <h2 className="text-sm font-medium text-high">
                {t('onboardingLanding.codingAgent')}
              </h2>
              <div className="grid gap-1.5">
                {executorOptions.map((agent) => {
                  const selected = selectedAgent === agent;

                  return (
                    <button
                      key={agent}
                      type="button"
                      onClick={() => setSelectedAgent(agent)}
                      className={cn(
                        'flex items-center gap-base rounded-sm border px-base py-half text-left',
                        selected
                          ? 'border-brand bg-brand/10'
                          : 'border-border bg-panel hover:bg-primary'
                      )}
                    >
                      <AgentIcon
                        agent={agent}
                        className="size-icon-xl shrink-0"
                      />
                      <span className="text-sm text-normal flex-1 truncate">
                        {getAgentName(agent)}
                      </span>
                      {selected && (
                        <CheckIcon
                          className="size-icon-xs text-brand shrink-0"
                          weight="bold"
                        />
                      )}
                    </button>
                  );
                })}
              </div>
            </section>

            {/* Column 2: Code Editor */}
            <section className="space-y-half">
              <h2 className="text-sm font-medium text-high">
                {t('onboardingLanding.codeEditor')}
              </h2>
              <div className="grid gap-1.5">
                {editorOptions.map((editor) => {
                  const selected = editorType === editor;

                  return (
                    <button
                      key={editor}
                      type="button"
                      onClick={() => setEditorType(editor)}
                      className={cn(
                        'flex items-center gap-base rounded-sm border px-base py-half text-left',
                        selected
                          ? 'border-brand bg-brand/10'
                          : 'border-border bg-panel hover:bg-primary'
                      )}
                    >
                      <IdeIcon
                        editorType={editor}
                        className="size-icon-sm shrink-0"
                      />
                      <span className="text-sm text-normal flex-1 truncate">
                        {getIdeName(editor)}
                      </span>
                      {selected && (
                        <CheckIcon
                          className="size-icon-xs text-brand shrink-0"
                          weight="bold"
                        />
                      )}
                    </button>
                  );
                })}
              </div>

              {editorType === EditorType.CUSTOM && (
                <div className="space-y-half">
                  <label className="text-sm font-medium text-normal">
                    {t('onboardingLanding.customCommand')}
                  </label>
                  <input
                    type="text"
                    value={customCommand}
                    onChange={(e) => setCustomCommand(e.target.value)}
                    placeholder={t(
                      'onboardingLanding.customCommandPlaceholder'
                    )}
                    className={cn(
                      'w-full bg-panel border rounded-sm px-base py-half text-sm text-high',
                      'placeholder:text-low placeholder:opacity-80 focus:outline-none',
                      'focus:ring-1 focus:ring-brand',
                      customCommand.trim() === ''
                        ? 'border-warning/60'
                        : 'border-border'
                    )}
                  />
                </div>
              )}
            </section>

            {/* Column 3: Notification Sound */}
            <section className="space-y-half">
              <h2 className="text-sm font-medium text-high">
                {t('onboardingLanding.notificationSound')}
              </h2>
              <div className="grid gap-1.5">
                {SOUND_OPTIONS.map((option) => {
                  const Icon = option.icon;
                  const selected = soundEnabled && soundFile === option.value;

                  return (
                    <button
                      key={option.value}
                      type="button"
                      onClick={() => handleSoundSelect(option.value)}
                      className={cn(
                        'flex items-center gap-base rounded-sm border px-base py-half text-left',
                        selected
                          ? 'border-brand bg-brand/10'
                          : 'border-border bg-panel hover:bg-primary'
                      )}
                    >
                      <Icon
                        className={cn(
                          'size-icon-sm shrink-0',
                          selected ? 'text-brand' : 'text-normal'
                        )}
                        weight={selected ? 'fill' : 'bold'}
                      />
                      <span className="text-sm text-normal flex-1 truncate">
                        {t(option.labelKey)}
                      </span>
                      {selected && (
                        <CheckIcon
                          className="size-icon-xs text-brand shrink-0"
                          weight="bold"
                        />
                      )}
                    </button>
                  );
                })}
                <button
                  type="button"
                  onClick={() => setSoundEnabled(false)}
                  className={cn(
                    'flex items-center gap-base rounded-sm border px-base py-half text-left',
                    !soundEnabled
                      ? 'border-brand bg-brand/10'
                      : 'border-border bg-panel hover:bg-primary'
                  )}
                >
                  <SpeakerXIcon
                    className={cn(
                      'size-icon-sm shrink-0',
                      !soundEnabled ? 'text-brand' : 'text-normal'
                    )}
                    weight={!soundEnabled ? 'fill' : 'bold'}
                  />
                  <span className="text-sm text-normal flex-1">
                    {t('onboardingLanding.noSound')}
                  </span>
                  {!soundEnabled && (
                    <CheckIcon
                      className="size-icon-xs text-brand shrink-0"
                      weight="bold"
                    />
                  )}
                </button>
              </div>
            </section>
          </div>
        </div>

        {/* Footer */}
        <div className="shrink-0 border-t border-border p-double pt-base flex items-center justify-between gap-base">
          <p className="text-xs text-low">
            {t('onboardingLanding.footer.beforeTerms')}{' '}
            <a
              href="https://www.vibekanban.com/terms"
              target="_blank"
              rel="noopener noreferrer"
              className="text-brand hover:underline"
            >
              {t('onboardingLanding.footer.termsAndConditions')}
            </a>{' '}
            {t('onboardingLanding.footer.and')}{' '}
            <a
              href="https://www.vibekanban.com/privacy"
              target="_blank"
              rel="noopener noreferrer"
              className="text-brand hover:underline"
            >
              {t('onboardingLanding.footer.privacyPolicy')}
            </a>
            .
          </p>
          <PrimaryButton
            value={
              saving
                ? t('onboardingLanding.actions.saving')
                : t('onboardingLanding.actions.continue')
            }
            onClick={handleContinue}
            disabled={!canContinue}
          />
        </div>
      </div>
    </div>
  );
}
