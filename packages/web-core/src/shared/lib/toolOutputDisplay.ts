import type { TFunction } from 'i18next';
import type { JsonValue } from 'shared/types';

export const TOOL_OUTPUT_DISPLAY_LIMIT = 2_000;
export const TOOL_OUTPUT_TRUNCATION_LIMIT = TOOL_OUTPUT_DISPLAY_LIMIT - 100;

const BINARY_SAMPLE_LIMIT = 50_000;
const STRUCTURED_SERIALIZATION_LIMIT = 50_000;
const STRUCTURED_DEPTH_LIMIT = 20;
const PANEL_STRUCTURED_DEPTH_LIMIT = 100;
const ESCAPE_CHARACTER = 0x1b;

type InspectionFailure = 'binary' | 'too_large' | 'too_deep';
type InspectionStatus = 'safe' | InspectionFailure;

interface InspectionState {
  depthLimit: number;
  remainingSize?: number;
}

export type ToolOutputNotice =
  | { kind: 'truncated'; omittedCharacters: number }
  | { kind: 'binary'; characters?: number }
  | { kind: 'too_large' }
  | { kind: 'too_deep' };

interface ToolOutputPreview {
  content: string;
  notice?: ToolOutputNotice;
  canViewFullOutput?: boolean;
}

export interface ToolPanelOutput {
  content: string;
  notice?: ToolOutputNotice;
}

function isTextCharacter(code: number): boolean {
  return (
    code === 9 ||
    code === 10 ||
    code === 13 ||
    (code >= 32 && (code < 127 || code > 159))
  );
}

function isBinaryLike(content: string): boolean {
  if (content.startsWith('%PDF-')) {
    return true;
  }

  const sampleLength = Math.min(content.length, BINARY_SAMPLE_LIMIT);
  let controlCharacters = 0;

  for (let index = 0; index < sampleLength; index += 1) {
    const code = content.charCodeAt(index);
    if (isTextCharacter(code) || code === ESCAPE_CHARACTER) {
      continue;
    }

    // Commands such as git ls-files -z use NULs to delimit text records.
    // A NUL two characters after another NUL is the alternating pattern of
    // UTF-16 text rather than a record delimiter, so it still counts.
    if (
      code === 0 &&
      content.charCodeAt(index - 2) !== 0 &&
      isTextCharacter(content.charCodeAt(index - 1)) &&
      (index + 1 === content.length ||
        isTextCharacter(content.charCodeAt(index + 1)))
    ) {
      continue;
    }

    controlCharacters += 1;
  }

  return controlCharacters >= 4 && controlCharacters / sampleLength >= 0.1;
}

function incompleteAnsiSequenceStart(
  content: string,
  cutoff: number
): number | null {
  for (let index = 0; index < cutoff; index += 1) {
    if (content.charCodeAt(index) !== ESCAPE_CHARACTER) {
      continue;
    }

    const sequenceStart = index;
    index += 1;
    if (index >= cutoff) {
      return sequenceStart;
    }

    const sequenceType = content[index];
    if (sequenceType === '[') {
      index += 1;
      while (index < cutoff) {
        const code = content.charCodeAt(index);
        if (code >= 0x40 && code <= 0x7e) {
          break;
        }
        index += 1;
      }
      if (index >= cutoff) {
        return sequenceStart;
      }
    } else if (sequenceType === ']') {
      let complete = false;
      index += 1;
      while (index < cutoff) {
        const code = content.charCodeAt(index);
        if (code === 0x07) {
          complete = true;
          break;
        }
        if (
          code === ESCAPE_CHARACTER &&
          index + 1 < cutoff &&
          content[index + 1] === '\\'
        ) {
          index += 1;
          complete = true;
          break;
        }
        index += 1;
      }
      if (!complete) {
        return sequenceStart;
      }
    }
  }

  return null;
}

function safeTruncationIndex(content: string): number {
  let cutoff = TOOL_OUTPUT_TRUNCATION_LIMIT;
  const precedingCode = content.charCodeAt(cutoff - 1);
  const followingCode = content.charCodeAt(cutoff);

  if (
    precedingCode >= 0xd800 &&
    precedingCode <= 0xdbff &&
    followingCode >= 0xdc00 &&
    followingCode <= 0xdfff
  ) {
    cutoff -= 1;
  }

  return incompleteAnsiSequenceStart(content, cutoff) ?? cutoff;
}

function addSize(state: InspectionState, amount: number): boolean {
  if (state.remainingSize === undefined) {
    return true;
  }
  state.remainingSize -= amount;
  return state.remainingSize >= 0;
}

function escapedJsonStringLength(value: string, remaining: number): number {
  let length = 2;

  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);

    if (
      code === 0x08 ||
      code === 0x09 ||
      code === 0x0a ||
      code === 0x0c ||
      code === 0x0d ||
      code === 0x22 ||
      code === 0x5c
    ) {
      length += 2;
    } else if (code < 0x20) {
      length += 6;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      const nextCode = value.charCodeAt(index + 1);
      if (nextCode >= 0xdc00 && nextCode <= 0xdfff) {
        length += 2;
        index += 1;
      } else {
        length += 6;
      }
    } else if (code >= 0xdc00 && code <= 0xdfff) {
      length += 6;
    } else {
      length += 1;
    }

    if (length > remaining) {
      return remaining + 1;
    }
  }

  return length;
}

function inspectString(
  value: string,
  state: InspectionState
): InspectionStatus {
  if (isBinaryLike(value)) {
    return 'binary';
  }
  if (state.remainingSize === undefined) {
    return 'safe';
  }
  return addSize(state, escapedJsonStringLength(value, state.remainingSize))
    ? 'safe'
    : 'too_large';
}

function inspectStructuredValue(
  value: JsonValue | undefined,
  depth: number,
  state: InspectionState
): InspectionStatus {
  if (depth > state.depthLimit) {
    return 'too_deep';
  }

  if (typeof value === 'string') {
    return inspectString(value, state);
  }

  if (value == null) {
    return addSize(state, 4) ? 'safe' : 'too_large';
  }

  if (typeof value === 'boolean') {
    return addSize(state, value ? 4 : 5) ? 'safe' : 'too_large';
  }

  if (typeof value === 'number') {
    return state.remainingSize === undefined ||
      addSize(state, JSON.stringify(value)?.length ?? 4)
      ? 'safe'
      : 'too_large';
  }

  if (Array.isArray(value)) {
    if (value.length === 0) {
      return addSize(state, 2) ? 'safe' : 'too_large';
    }
    if (!addSize(state, 2)) {
      return 'too_large';
    }

    for (let index = 0; index < value.length; index += 1) {
      if (!addSize(state, (depth + 1) * 2)) {
        return 'too_large';
      }
      const status = inspectStructuredValue(value[index], depth + 1, state);
      if (status !== 'safe') {
        return status;
      }
      if (!addSize(state, 2)) {
        return 'too_large';
      }
    }

    return addSize(state, depth * 2 + 1) ? 'safe' : 'too_large';
  }

  if (!addSize(state, 1)) {
    return 'too_large';
  }
  let hasProperties = false;

  for (const key in value) {
    if (!Object.prototype.hasOwnProperty.call(value, key)) {
      continue;
    }
    const child = value[key];
    if (child === undefined) {
      continue;
    }

    if (!hasProperties) {
      hasProperties = true;
      if (!addSize(state, 1)) {
        return 'too_large';
      }
    }
    const keyStatus = inspectString(key, state);
    if (keyStatus !== 'safe') {
      return keyStatus;
    }
    if (!addSize(state, (depth + 1) * 2 + 2)) {
      return 'too_large';
    }
    const status = inspectStructuredValue(child, depth + 1, state);
    if (status !== 'safe') {
      return status;
    }
    if (!addSize(state, 2)) {
      return 'too_large';
    }
  }

  if (!hasProperties) {
    return addSize(state, 1) ? 'safe' : 'too_large';
  }
  return addSize(state, depth * 2 + 1) ? 'safe' : 'too_large';
}

function binaryOutputNotice(content: string): ToolOutputNotice {
  return { kind: 'binary', characters: content.length };
}

function structuredOutputNotice(status: InspectionFailure): ToolOutputNotice {
  return { kind: status };
}

export function formatToolOutputNotice(
  notice: ToolOutputNotice,
  t: TFunction
): string {
  switch (notice.kind) {
    case 'truncated':
      return t('common:conversation.toolOutput.truncated', {
        characters: notice.omittedCharacters,
      });
    case 'binary':
      return notice.characters === undefined
        ? t('common:conversation.toolOutput.binary')
        : t('common:conversation.toolOutput.binaryWithSize', {
            characters: notice.characters,
          });
    case 'too_large':
      return t('common:conversation.toolOutput.tooLarge');
    case 'too_deep':
      return t('common:conversation.toolOutput.tooDeep');
  }
}

function prepareToolOutputForDisplay(content: string): ToolOutputPreview {
  if (isBinaryLike(content)) {
    return { content: '', notice: binaryOutputNotice(content) };
  }

  if (content.length <= TOOL_OUTPUT_DISPLAY_LIMIT) {
    return { content };
  }

  const cutoff = safeTruncationIndex(content);
  const omittedCharacters = content.length - cutoff;
  return {
    content: content.slice(0, cutoff),
    notice: { kind: 'truncated', omittedCharacters },
    canViewFullOutput: true,
  };
}

export function prepareToolResultForDisplay(
  value: JsonValue
): ToolOutputPreview {
  if (typeof value === 'string') {
    return prepareToolOutputForDisplay(value);
  }

  const status = inspectStructuredValue(value, 0, {
    depthLimit: STRUCTURED_DEPTH_LIMIT,
    remainingSize: STRUCTURED_SERIALIZATION_LIMIT,
  });
  if (status !== 'safe') {
    return {
      content: '',
      notice: structuredOutputNotice(status),
      canViewFullOutput: status !== 'binary',
    };
  }

  return prepareToolOutputForDisplay(JSON.stringify(value, null, 2));
}

export function prepareToolResultForPanel(value: JsonValue): ToolPanelOutput {
  if (typeof value === 'string') {
    return isBinaryLike(value)
      ? { content: '', notice: binaryOutputNotice(value) }
      : { content: value };
  }

  const status = inspectStructuredValue(value, 0, {
    depthLimit: PANEL_STRUCTURED_DEPTH_LIMIT,
  });
  if (status !== 'safe') {
    return { content: '', notice: structuredOutputNotice(status) };
  }

  try {
    return { content: JSON.stringify(value, null, 2) };
  } catch (error) {
    if (error instanceof RangeError) {
      return { content: '', notice: structuredOutputNotice('too_large') };
    }
    throw error;
  }
}

export function prepareSubagentResultForDisplay(
  value: JsonValue | undefined
): ToolOutputPreview | null {
  if (!value) {
    return null;
  }
  return prepareToolResultForDisplay(value);
}
