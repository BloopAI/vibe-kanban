import { useCallback, useEffect, useRef, useState } from 'react';
import { CheckIcon, XIcon } from '@phosphor-icons/react';
import { useQuery } from '@tanstack/react-query';
import { useTranslation } from 'react-i18next';
import { ThemeMode } from 'shared/types';
import {
  OAuthDialog,
  type OAuthProvider,
} from '@/shared/dialogs/global/OAuthDialog';
import { usePostHog } from 'posthog-js/react';
import { useUserSystem } from '@/shared/hooks/useUserSystem';
import { useTheme } from '@/shared/hooks/useTheme';
import { OAuthSignInButton } from '@vibe/ui/components/OAuthButtons';
import { PrimaryButton } from '@vibe/ui/components/PrimaryButton';
import { oauthApi, type AuthMethodsResponse } from '@/shared/lib/api';
import { getFirstProjectDestination } from '@/shared/lib/firstProjectDestination';
import { useOrganizationStore } from '@/shared/stores/useOrganizationStore';
import { isTauriApp } from '@/shared/lib/platform';
import { useAppNavigation } from '@/shared/hooks/useAppNavigation';
import { useCloudAvailable } from '@/shared/hooks/useCloudAvailability';

type OnboardingDestination =
  { kind: 'workspaces-create' } | { kind: 'project'; projectId: string };

const COMPARISON_ROWS = [
  {
    feature: 'Use kanban board to track issues',
    signedIn: true,
    skip: false,
  },
  {
    feature: 'Invite team to collaborate',
    signedIn: true,
    skip: false,
  },
  {
    feature: 'Organise work into projects and organizations',
    signedIn: true,
    skip: false,
  },
  {
    feature: 'Create workspaces',
    signedIn: true,
    skip: true,
  },
];

const REMOTE_ONBOARDING_EVENTS = {
  STAGE_VIEWED: 'remote_onboarding_ui_stage_viewed',
  STAGE_SUBMITTED: 'remote_onboarding_ui_stage_submitted',
  STAGE_COMPLETED: 'remote_onboarding_ui_stage_completed',
  STAGE_FAILED: 'remote_onboarding_ui_stage_failed',
  PROVIDER_CLICKED: 'remote_onboarding_ui_sign_in_provider_clicked',
  PROVIDER_RESULT: 'remote_onboarding_ui_sign_in_provider_result',
  MORE_OPTIONS_OPENED: 'remote_onboarding_ui_sign_in_more_options_opened',
} as const;

type SignInCompletionMethod =
  | 'continue_logged_in'
  | 'skip_sign_in'
  | 'auth_dialog'
  | 'local_auth'
  | 'oauth_github'
  | 'oauth_google';
function resolveTheme(theme: ThemeMode): 'light' | 'dark' {
  if (theme === ThemeMode.SYSTEM) {
    return window.matchMedia('(prefers-color-scheme: dark)').matches
      ? 'dark'
      : 'light';
  }
  return theme === ThemeMode.DARK ? 'dark' : 'light';
}

export function OnboardingSignInPage() {
  const cloudAvailable = useCloudAvailable();
  return cloudAvailable ? (
    <CloudOnboardingSignInPage />
  ) : (
    <NoCloudOnboardingRedirect />
  );
}

/** Without a cloud there is nothing to sign in to: finish onboarding. */
function NoCloudOnboardingRedirect() {
  const appNavigation = useAppNavigation();
  const { config, loading, updateAndSaveConfig } = useUserSystem();
  const hasStartedRef = useRef(false);

  useEffect(() => {
    if (loading || !config || hasStartedRef.current) return;
    hasStartedRef.current = true;

    void (async () => {
      if (!config.remote_onboarding_acknowledged) {
        await updateAndSaveConfig({
          remote_onboarding_acknowledged: true,
          onboarding_acknowledged: true,
          disclaimer_acknowledged: true,
        });
      }
      appNavigation.goToWorkspacesCreate({ replace: true });
    })();
  }, [appNavigation, config, loading, updateAndSaveConfig]);

  return (
    <div className="h-screen bg-primary flex items-center justify-center">
      <p className="text-low">Loading...</p>
    </div>
  );
}

function CloudOnboardingSignInPage() {
  const appNavigation = useAppNavigation();
  const { t } = useTranslation('common');
  const { theme } = useTheme();
  const posthog = usePostHog();
  const { config, loginStatus, loading, updateAndSaveConfig } = useUserSystem();
  const setSelectedOrgId = useOrganizationStore((s) => s.setSelectedOrgId);

  const [showComparison, setShowComparison] = useState(false);
  const [saving, setSaving] = useState(false);
  const isCompletingOnboardingRef = useRef(false);
  const hasTrackedStageViewRef = useRef(false);
  const hasRedirectedToRootRef = useRef(false);
  const [pendingProvider, setPendingProvider] = useState<OAuthProvider | null>(
    null
  );
  const [isAuthDialogOpen, setIsAuthDialogOpen] = useState(false);
  const {
    data: authMethods,
    error: authMethodsError,
    isError: isAuthMethodsError,
  } = useQuery({
    queryKey: ['auth', 'methods'],
    queryFn: (): Promise<AuthMethodsResponse> => oauthApi.authMethods(),
    staleTime: 60_000,
  });
  const hasLocalAuth = authMethods?.local_auth_enabled ?? false;
  const oauthProviders = authMethods?.oauth_providers ?? [];
  const hasOAuthProviders = oauthProviders.length > 0;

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

  const isLoggedIn = loginStatus?.status === 'loggedin';

  useEffect(() => {
    if (loading || !config || hasTrackedStageViewRef.current) return;

    trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.STAGE_VIEWED, {
      stage: 'sign_in',
      is_logged_in: isLoggedIn,
    });
    hasTrackedStageViewRef.current = true;
  }, [config, isLoggedIn, loading, trackRemoteOnboardingEvent]);

  useEffect(() => {
    if (!config?.remote_onboarding_acknowledged) {
      return;
    }
    if (isCompletingOnboardingRef.current || hasRedirectedToRootRef.current) {
      return;
    }

    hasRedirectedToRootRef.current = true;
    appNavigation.goToRoot({ replace: true });
  }, [appNavigation, config?.remote_onboarding_acknowledged]);

  const getOnboardingDestination = async (): Promise<OnboardingDestination> => {
    const firstProjectDestination =
      await getFirstProjectDestination(setSelectedOrgId);
    if (
      !firstProjectDestination ||
      firstProjectDestination.kind !== 'project'
    ) {
      trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.STAGE_FAILED, {
        stage: 'sign_in',
        reason: 'destination_lookup_failed',
      });
      return { kind: 'workspaces-create' };
    }

    return firstProjectDestination;
  };

  const finishOnboarding = async (options: {
    method: SignInCompletionMethod;
  }) => {
    if (!config || saving || isCompletingOnboardingRef.current) return;

    trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.STAGE_SUBMITTED, {
      stage: 'sign_in',
      method: options.method,
      is_logged_in: isLoggedIn,
    });

    isCompletingOnboardingRef.current = true;
    setSaving(true);
    const success = await updateAndSaveConfig({
      remote_onboarding_acknowledged: true,
      onboarding_acknowledged: true,
      disclaimer_acknowledged: true,
    });

    if (!success) {
      trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.STAGE_FAILED, {
        stage: 'sign_in',
        method: options.method,
        reason: 'config_save_failed',
      });
      isCompletingOnboardingRef.current = false;
      setSaving(false);
      return;
    }

    const destination = await getOnboardingDestination();
    trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.STAGE_COMPLETED, {
      stage: 'sign_in',
      method: options.method,
      destination_kind: destination.kind,
      destination_project_id:
        destination.kind === 'project' ? destination.projectId : null,
    });
    switch (destination.kind) {
      case 'workspaces-create':
        appNavigation.goToWorkspacesCreate({ replace: true });
        return;
      case 'project':
        appNavigation.goToProject(destination.projectId, { replace: true });
        return;
    }
  };

  const handleProviderSignIn = async (provider: OAuthProvider) => {
    if (saving || pendingProvider) return;

    trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.PROVIDER_CLICKED, {
      stage: 'sign_in',
      provider,
    });

    setPendingProvider(provider);
    const didSignIn = await OAuthDialog.show({ initialProvider: provider });
    setPendingProvider(null);

    trackRemoteOnboardingEvent(REMOTE_ONBOARDING_EVENTS.PROVIDER_RESULT, {
      stage: 'sign_in',
      provider,
      result: didSignIn ? 'success' : 'cancelled',
    });

    if (didSignIn) {
      await finishOnboarding({
        method: provider === 'github' ? 'oauth_github' : 'oauth_google',
      });
    }
  };

  const handleDialogSignIn = async () => {
    if (saving || pendingProvider || isAuthDialogOpen) return;

    setIsAuthDialogOpen(true);
    let profile = null;
    try {
      profile = await OAuthDialog.show({});
    } finally {
      setIsAuthDialogOpen(false);
    }

    if (profile) {
      await finishOnboarding({
        method: 'auth_dialog',
      });
    }
  };

  if (loading || !config) {
    return (
      <div className="h-screen bg-primary flex items-center justify-center">
        <p className="text-low">Loading...</p>
      </div>
    );
  }

  if (
    config.remote_onboarding_acknowledged &&
    !isCompletingOnboardingRef.current
  ) {
    return null;
  }

  return (
    <div className="h-screen overflow-auto bg-primary">
      {isTauriApp() && (
        <div
          data-tauri-drag-region
          className="fixed inset-x-0 top-0 h-10 z-10"
        />
      )}
      <div className="mx-auto flex min-h-full w-full max-w-3xl flex-col justify-center px-base py-double">
        <div className="rounded-sm border border-border bg-secondary p-double space-y-double">
          <header className="space-y-double text-center">
            <div className="flex justify-center">
              <img
                src={logoSrc}
                alt="Vibe Kanban"
                className="h-8 w-auto logo"
              />
            </div>
            {!isLoggedIn && (
              <p className="text-sm text-low">
                {t('onboardingSignIn.subtitle')}
              </p>
            )}
          </header>

          {isAuthMethodsError && !isLoggedIn && (
            <div className="rounded-sm border border-error/30 bg-error/10 p-base">
              <p className="text-sm text-high">
                {authMethodsError instanceof Error
                  ? authMethodsError.message
                  : 'Failed to load available sign-in methods.'}
              </p>
            </div>
          )}

          {isLoggedIn ? (
            <section className="space-y-base">
              <p className="text-sm text-normal text-center">
                {t('onboardingSignIn.signedInAs', {
                  name:
                    loginStatus.profile?.username ||
                    loginStatus.profile?.email ||
                    'your account',
                })}
              </p>
              <div className="flex justify-end">
                <PrimaryButton
                  value={saving ? 'Continuing...' : 'Continue'}
                  onClick={() =>
                    void finishOnboarding({ method: 'continue_logged_in' })
                  }
                  disabled={saving}
                />
              </div>
            </section>
          ) : (
            <>
              <section className="flex flex-col items-center gap-2">
                {!isAuthMethodsError && hasLocalAuth ? (
                  <PrimaryButton
                    value={isAuthDialogOpen ? 'Opening sign in...' : 'Sign in'}
                    onClick={() => void handleDialogSignIn()}
                    disabled={
                      saving || pendingProvider !== null || isAuthDialogOpen
                    }
                  />
                ) : !isAuthMethodsError ? (
                  <>
                    {hasOAuthProviders && oauthProviders.includes('github') && (
                      <OAuthSignInButton
                        provider="github"
                        onClick={() => void handleProviderSignIn('github')}
                        disabled={saving || pendingProvider !== null}
                        loading={pendingProvider === 'github'}
                        loadingText="Opening GitHub..."
                      />
                    )}
                    {hasOAuthProviders && oauthProviders.includes('google') && (
                      <OAuthSignInButton
                        provider="google"
                        onClick={() => void handleProviderSignIn('google')}
                        disabled={saving || pendingProvider !== null}
                        loading={pendingProvider === 'google'}
                        loadingText="Opening Google..."
                      />
                    )}
                    {hasOAuthProviders && oauthProviders.includes('entra_id') && (
                      <OAuthSignInButton
                        provider="entra_id"
                        onClick={() => void handleProviderSignIn('entra_id')}
                        disabled={saving || pendingProvider !== null}
                        loading={pendingProvider === 'entra_id'}
                        loadingText="Opening Microsoft..."
                      />
                    )}
                  </>
                ) : null}
              </section>

              <div className="flex justify-center">
                <button
                  type="button"
                  className="text-sm text-low hover:text-normal underline underline-offset-2"
                  onClick={() => {
                    if (!showComparison) {
                      trackRemoteOnboardingEvent(
                        REMOTE_ONBOARDING_EVENTS.MORE_OPTIONS_OPENED,
                        {
                          stage: 'sign_in',
                        }
                      );
                    }
                    setShowComparison(true);
                  }}
                  disabled={saving || pendingProvider !== null}
                >
                  {t('onboardingSignIn.moreOptions')}
                </button>
              </div>
            </>
          )}

          {showComparison && !isLoggedIn && (
            <section className="space-y-base rounded-sm border border-border bg-panel p-base">
              <div className="overflow-x-auto rounded-sm border border-border">
                <table className="w-full border-collapse">
                  <thead className="bg-secondary text-xs font-medium text-low">
                    <tr>
                      <th className="px-base py-half text-left">
                        {t('onboardingSignIn.featureHeader')}
                      </th>
                      <th className="px-base py-half text-left border-l border-border">
                        {t('onboardingSignIn.signedInHeader')}
                      </th>
                      <th className="px-base py-half text-left border-l border-border">
                        {t('onboardingSignIn.skipSignInHeader')}
                      </th>
                    </tr>
                  </thead>
                  <tbody className="text-sm">
                    {COMPARISON_ROWS.map((row, index) => (
                      <tr
                        key={row.feature}
                        className={index > 0 ? 'border-t border-border' : ''}
                      >
                        <td className="px-base py-half text-normal align-top">
                          {row.feature}
                        </td>
                        <td className="px-base py-half align-top border-l border-border text-center">
                          {row.signedIn ? (
                            <>
                              <CheckIcon
                                className="size-icon-xs text-success inline"
                                weight="bold"
                              />
                              <span className="sr-only">
                                {t('onboardingSignIn.yes')}
                              </span>
                            </>
                          ) : (
                            <>
                              <XIcon
                                className="size-icon-xs text-warning inline"
                                weight="bold"
                              />
                              <span className="sr-only">
                                {t('onboardingSignIn.no')}
                              </span>
                            </>
                          )}
                        </td>
                        <td className="px-base py-half align-top border-l border-border text-center">
                          {row.skip ? (
                            <>
                              <CheckIcon
                                className="size-icon-xs text-success inline"
                                weight="bold"
                              />
                              <span className="sr-only">
                                {t('onboardingSignIn.yes')}
                              </span>
                            </>
                          ) : (
                            <>
                              <XIcon
                                className="size-icon-xs text-warning inline"
                                weight="bold"
                              />
                              <span className="sr-only">
                                {t('onboardingSignIn.no')}
                              </span>
                            </>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              <div className="flex justify-end">
                <PrimaryButton
                  value={
                    saving
                      ? 'Continuing...'
                      : 'I understand, continue without signing in'
                  }
                  variant="tertiary"
                  onClick={() =>
                    void finishOnboarding({ method: 'skip_sign_in' })
                  }
                  disabled={saving || pendingProvider !== null}
                />
              </div>
            </section>
          )}
        </div>
      </div>
    </div>
  );
}
