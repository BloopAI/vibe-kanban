import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { WorkspaceWithStats } from '@vibe/ui/components/IssueWorkspaceCard';
import { IssueWorkspacesSectionContainer } from './IssueWorkspacesSectionContainer';

const rendered = vi.hoisted(() => ({
  workspaces: [] as WorkspaceWithStats[],
}));

vi.mock('@vibe/ui/components/IssueWorkspacesSection', () => ({
  IssueWorkspacesSection: (props: { workspaces: WorkspaceWithStats[] }) => {
    rendered.workspaces = props.workspaces;
    return null;
  },
}));
vi.mock('@vibe/ui/components/ConfirmDialog', () => ({ ConfirmDialog: {} }));
vi.mock('@vibe/ui/components/DeleteWorkspaceDialog', () => ({
  DeleteWorkspaceDialog: {},
}));
vi.mock('@tanstack/react-router', () => ({ useParams: () => ({}) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock('@/shared/hooks/useProjectContext', () => ({
  useProjectContext: () => ({
    pullRequests: [],
    issues: [],
    getWorkspacesForIssue: () => [
      { id: 'valid', local_workspace_id: 'local-active' },
      { id: 'archived', local_workspace_id: 'local-archived' },
      { id: 'stale', local_workspace_id: 'local-deleted' },
      { id: 'unlinked', local_workspace_id: null },
    ],
  }),
}));
vi.mock('@/shared/hooks/useWorkspaceContext', () => ({
  useWorkspaceContext: () => ({
    activeWorkspaces: [{ id: 'local-active' }],
    archivedWorkspaces: [{ id: 'local-archived' }],
  }),
}));
vi.mock('@/shared/hooks/useOrgContext', () => ({
  useOrgContext: () => ({ membersWithProfilesById: new Map() }),
}));
vi.mock('@/shared/hooks/useUserContext', () => ({
  useUserContext: () => ({ workspaces: [] }),
}));
vi.mock('@/shared/hooks/auth/useAuth', () => ({
  useAuth: () => ({ userId: 'user' }),
}));
vi.mock('@/shared/hooks/useAppNavigation', () => ({
  useAppNavigation: () => ({}),
}));
vi.mock('@/shared/hooks/useProjectWorkspaceCreateDraft', () => ({
  useProjectWorkspaceCreateDraft: () => ({}),
}));
vi.mock('@/shared/lib/api', () => ({ workspacesApi: {} }));
vi.mock('@/shared/lib/workspaceDefaults', () => ({}));
vi.mock('@/shared/lib/workspaceCreateState', () => ({}));

describe('IssueWorkspacesSectionContainer', () => {
  it('exposes a local workspace id only when the local workspace exists', () => {
    renderToStaticMarkup(<IssueWorkspacesSectionContainer issueId="issue" />);

    expect(
      rendered.workspaces.map(({ id, localWorkspaceId }) => [
        id,
        localWorkspaceId,
      ])
    ).toEqual([
      ['valid', 'local-active'],
      ['archived', 'local-archived'],
      ['stale', null],
      ['unlinked', null],
    ]);
  });
});
