import { useContext } from 'react';
import { createHmrContext } from '@/shared/lib/hmrContext';
import type { LogsPanelContent } from '@/shared/types/actions';
import type { JsonValue } from 'shared/types';

export interface LogsPanelContextValue {
  logsPanelContent: LogsPanelContent | null;
  logSearchQuery: string;
  logMatchIndices: number[];
  logCurrentMatchIdx: number;
  setLogSearchQuery: (query: string) => void;
  setLogMatchIndices: (indices: number[]) => void;
  handleLogPrevMatch: () => void;
  handleLogNextMatch: () => void;
  viewProcessInPanel: (processId: string) => void;
  viewToolContentInPanel: (
    toolName: string,
    value: JsonValue,
    command?: string
  ) => void;
  expandTerminal: () => void;
  collapseTerminal: () => void;
  isTerminalExpanded: boolean;
}

export interface LogsPanelActionsContextValue {
  viewProcessInPanel: (processId: string) => void;
  viewToolContentInPanel: (
    toolName: string,
    value: JsonValue,
    command?: string
  ) => void;
  expandTerminal: () => void;
  collapseTerminal: () => void;
}

const defaultValue: LogsPanelContextValue = {
  logsPanelContent: null,
  logSearchQuery: '',
  logMatchIndices: [],
  logCurrentMatchIdx: 0,
  setLogSearchQuery: () => {},
  setLogMatchIndices: () => {},
  handleLogPrevMatch: () => {},
  handleLogNextMatch: () => {},
  viewProcessInPanel: () => {},
  viewToolContentInPanel: () => {},
  expandTerminal: () => {},
  collapseTerminal: () => {},
  isTerminalExpanded: false,
};

const defaultActionsValue: LogsPanelActionsContextValue = {
  viewProcessInPanel: () => {},
  viewToolContentInPanel: () => {},
  expandTerminal: () => {},
  collapseTerminal: () => {},
};

export const LogsPanelContext = createHmrContext<LogsPanelContextValue>(
  'LogsPanelContext',
  defaultValue
);

export const LogsPanelActionsContext =
  createHmrContext<LogsPanelActionsContextValue>(
    'LogsPanelActionsContext',
    defaultActionsValue
  );

export function useLogsPanel(): LogsPanelContextValue {
  return useContext(LogsPanelContext);
}

export function useLogsPanelActions(): LogsPanelActionsContextValue {
  return useContext(LogsPanelActionsContext);
}
