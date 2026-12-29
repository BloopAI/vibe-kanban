import { describe, expect, it } from 'vitest';
import type { NormalizedEntryType } from 'shared/types';
import type { PatchTypeWithKey } from '@/shared/hooks/useConversationHistory/types';
import { formatChatTranscript } from './formatChatTranscript';

const entry = (
  entry_type: NormalizedEntryType,
  content = ''
): PatchTypeWithKey => ({
  type: 'NORMALIZED_ENTRY',
  content: { entry_type, content, timestamp: null },
  patchKey: 'p:0',
  executionProcessId: 'p',
});

describe('formatChatTranscript', () => {
  it('writes messages, thoughts and commands in order', () => {
    const transcript = formatChatTranscript([
      entry({ type: 'user_message' }, 'Fix the bug'),
      entry({ type: 'thinking' }, 'Look at the logs'),
      entry({
        type: 'tool_use',
        tool_name: 'Bash',
        status: { status: 'failed' },
        action_type: {
          action: 'command_run',
          command: 'pnpm test',
          category: 'other',
          result: {
            output: '1 failed',
            exit_status: { type: 'exit_code', code: 1 },
          },
        },
      }),
      entry({ type: 'assistant_message' }, 'The test fails.'),
    ]);

    expect(transcript).toBe(
      [
        '## User\n\nFix the bug',
        '## Thinking\n\nLook at the logs',
        '## Command (failed)\n\n$ pnpm test\n1 failed\nexit code: 1',
        '## Assistant\n\nThe test fails.',
      ].join('\n\n') + '\n'
    );
  });

  it('includes file changes and tool arguments and results', () => {
    const transcript = formatChatTranscript([
      entry({
        type: 'tool_use',
        tool_name: 'Edit',
        status: { status: 'success' },
        action_type: {
          action: 'file_edit',
          path: 'a.ts',
          changes: [
            { action: 'edit', unified_diff: '-a\n+b', has_line_numbers: false },
            { action: 'rename', new_path: 'b.ts' },
          ],
        },
      }),
      entry({
        type: 'tool_use',
        tool_name: 'lookup',
        status: { status: 'success' },
        action_type: {
          action: 'tool',
          tool_name: 'lookup',
          arguments: { id: 1 },
          result: { type: { type: 'markdown' }, value: 'found' },
        },
      }),
    ]);

    expect(transcript).toContain(
      '## File edit\n\na.ts\n-a\n+b\nrenamed to b.ts'
    );
    expect(transcript).toContain('## Tool: lookup\n\n{\n  "id": 1\n}\nfound');
  });

  it('includes raw script output and skips UI-only entries', () => {
    const transcript = formatChatTranscript([
      entry({ type: 'loading' }),
      entry({
        type: 'token_usage_info',
        total_tokens: 1,
        model_context_window: 2,
      }),
      {
        type: 'STDERR',
        content: 'warning',
        patchKey: 'p:1',
        executionProcessId: 'p',
      },
    ]);

    expect(transcript).toBe('## Error output\n\nwarning\n');
  });

  it('is empty when there is nothing to export', () => {
    expect(formatChatTranscript([])).toBe('');
  });

  it('includes the options offered with a question', () => {
    const transcript = formatChatTranscript([
      entry({
        type: 'tool_use',
        tool_name: 'AskUserQuestion',
        status: { status: 'success' },
        action_type: {
          action: 'ask_user_question',
          questions: [
            {
              question: 'Which database?',
              header: 'DB',
              multiSelect: false,
              options: [{ label: 'SQLite', description: 'local file' }],
            },
          ],
        },
      }),
    ]);

    expect(transcript).toContain('Which database?\n- SQLite: local file');
  });
});
