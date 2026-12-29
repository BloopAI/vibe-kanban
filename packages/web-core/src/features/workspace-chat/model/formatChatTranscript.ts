import type {
  ActionType,
  FileChange,
  JsonValue,
  NormalizedEntry,
  ToolResult,
  ToolStatus,
} from 'shared/types';
import type { PatchTypeWithKey } from '@/shared/hooks/useConversationHistory/types';

type Section = readonly [title: string, ...body: string[]];

const stringify = (value: JsonValue): string =>
  typeof value === 'string' ? value : JSON.stringify(value, null, 2);

const formatResult = (result: ToolResult | null): string =>
  result ? stringify(result.value) : '';

function formatFileChange(change: FileChange): string {
  switch (change.action) {
    case 'write':
      return change.content;
    case 'edit':
      return change.unified_diff;
    case 'rename':
      return `renamed to ${change.new_path}`;
    case 'delete':
      return 'deleted';
  }
}

function formatAction(action: ActionType): Section {
  switch (action.action) {
    case 'file_read':
      return ['File read', action.path];
    case 'file_edit':
      return [
        'File edit',
        action.path,
        ...action.changes.map(formatFileChange),
      ];
    case 'command_run': {
      const exit = action.result?.exit_status;
      return [
        'Command',
        `$ ${action.command}`,
        action.result?.output ?? '',
        !exit
          ? ''
          : exit.type === 'exit_code'
            ? `exit code: ${exit.code}`
            : `succeeded: ${exit.success}`,
      ];
    }
    case 'search':
      return ['Search', action.query];
    case 'web_fetch':
      return ['Web fetch', action.url];
    case 'tool':
      return [
        `Tool: ${action.tool_name}`,
        action.arguments === null ? '' : stringify(action.arguments),
        formatResult(action.result),
      ];
    case 'task_create':
      return [
        action.subagent_type ? `Task: ${action.subagent_type}` : 'Task',
        action.description,
        formatResult(action.result),
      ];
    case 'plan_presentation':
      return ['Plan', action.plan];
    case 'todo_management':
      return [
        'Todos',
        ...action.todos.map((todo) => `- [${todo.status}] ${todo.content}`),
      ];
    case 'ask_user_question':
      return [
        'Questions',
        ...action.questions.flatMap((q) => [
          q.question,
          ...q.options.map((o) => `- ${o.label}: ${o.description}`),
        ]),
      ];
    case 'other':
      return ['Action', action.description];
  }
}

function formatStatus(status: ToolStatus): string {
  switch (status.status) {
    case 'success':
    case 'created':
      return '';
    case 'denied':
      return status.reason ? ` (denied: ${status.reason})` : ' (denied)';
    case 'pending_approval':
      return ' (pending approval)';
    case 'timed_out':
      return ' (timed out)';
    case 'failed':
      return ' (failed)';
  }
}

function formatEntry({ entry_type, content }: NormalizedEntry): Section | null {
  switch (entry_type.type) {
    case 'user_message':
      return ['User', content];
    case 'assistant_message':
      return ['Assistant', content];
    case 'thinking':
      return ['Thinking', content];
    case 'system_message':
      return ['System', content];
    case 'error_message':
      return ['Error', content];
    case 'user_feedback':
      return [`User feedback (denied ${entry_type.denied_tool})`, content];
    case 'user_answered_questions':
      return [
        'User answers',
        ...entry_type.answers.map(
          (a) => `${a.question}\n${a.answer.join(', ')}`
        ),
      ];
    case 'tool_use': {
      const [title, ...body] = formatAction(entry_type.action_type);
      return [`${title}${formatStatus(entry_type.status)}`, ...body];
    }
    case 'loading':
    case 'next_action':
    case 'token_usage_info':
      return null;
  }
}

function formatPatch(patch: PatchTypeWithKey): Section | null {
  switch (patch.type) {
    case 'NORMALIZED_ENTRY':
      return formatEntry(patch.content);
    case 'STDOUT':
      return ['Output', patch.content];
    case 'STDERR':
      return ['Error output', patch.content];
    case 'DIFF':
      return null;
  }
}

/** Plain-text transcript of a chat session, for handing off to another agent. */
export function formatChatTranscript(
  entries: readonly PatchTypeWithKey[]
): string {
  const sections = entries.flatMap((patch) => {
    const section = formatPatch(patch);
    if (!section) return [];

    const [title, ...body] = section;
    return [`## ${title}\n\n${body.filter(Boolean).join('\n')}`];
  });

  return sections.length > 0 ? `${sections.join('\n\n')}\n` : '';
}
