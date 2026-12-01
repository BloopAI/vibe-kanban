import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import type { JsonValue } from 'shared/types';
import {
  TOOL_OUTPUT_DISPLAY_LIMIT,
  TOOL_OUTPUT_TRUNCATION_LIMIT,
  prepareSubagentResultForDisplay,
  prepareToolResultForDisplay,
  prepareToolResultForPanel,
} from './toolOutputDisplay.ts';

describe('prepareToolResultForDisplay', () => {
  it('preserves ordinary text output', () => {
    const content = 'first line\nsecond line\twith a tab';

    assert.deepEqual(prepareToolResultForDisplay(content), { content });
  });

  it('omits binary-like output without exposing its bytes', () => {
    const content = `%PDF-1.7\n${'printable-pdf-stream'.repeat(100)}`;
    const result = prepareToolResultForDisplay(content);

    assert.match(result.notice ?? '', /binary tool output.+not displayed/i);
    assert.equal(result.content, '');
    assert.ok(!result.canViewFullOutput);
  });

  it('detects binary data after a text header', () => {
    const content = `${'metadata\n'.repeat(1_000)}${'binary\0\x01'.repeat(5_000)}`;
    const result = prepareToolResultForDisplay(content);

    assert.match(result.notice ?? '', /binary tool output.+not displayed/i);
    assert.equal(result.content, '');
  });

  it('does not split a surrogate pair at the display limit', () => {
    const content = `${'a'.repeat(TOOL_OUTPUT_TRUNCATION_LIMIT - 1)}😀${'b'.repeat(200)}`;
    const { content: displayed } = prepareToolResultForDisplay(content);

    assert.equal(displayed, 'a'.repeat(TOOL_OUTPUT_TRUNCATION_LIMIT - 1));
    assert.notEqual(displayed.charCodeAt(displayed.length - 1), 0xd83d);
  });

  it('does not split an ANSI sequence at the display limit', () => {
    const content = `${'a'.repeat(TOOL_OUTPUT_TRUNCATION_LIMIT - 4)}\x1b[31m${'r'.repeat(200)}`;
    const { content: displayed } = prepareToolResultForDisplay(content);

    assert.equal(displayed, 'a'.repeat(TOOL_OUTPUT_TRUNCATION_LIMIT - 4));
    assert.doesNotMatch(displayed, /\x1b/);
  });

  it('does not split an ANSI OSC sequence at the display limit', () => {
    const content = `${'a'.repeat(TOOL_OUTPUT_TRUNCATION_LIMIT - 10)}\x1b]8;;https://example.com\x07${'r'.repeat(200)}`;
    const { content: displayed } = prepareToolResultForDisplay(content);

    assert.equal(displayed, 'a'.repeat(TOOL_OUTPUT_TRUNCATION_LIMIT - 10));
    assert.doesNotMatch(displayed, /\x1b/);
  });

  it('preserves complete ANSI OSC terminators before the display limit', () => {
    for (const terminator of ['\x07', '\x1b\\']) {
      const sequence = `\x1b]0;title${terminator}`;
      const content = `prefix${sequence}${'a'.repeat(TOOL_OUTPUT_DISPLAY_LIMIT)}`;
      const { content: displayed } = prepareToolResultForDisplay(content);

      assert.match(displayed, /\x1b]0;title/);
      assert.ok(displayed.length <= TOOL_OUTPUT_TRUNCATION_LIMIT);
    }
  });

  it('bounds large text output and explains the omission', () => {
    const content = 'a'.repeat(TOOL_OUTPUT_TRUNCATION_LIMIT + 10_000);
    const result = prepareToolResultForDisplay(content);

    assert.match(result.notice ?? '', /10,000 characters? omitted/i);
    assert.equal(result.content, 'a'.repeat(TOOL_OUTPUT_TRUNCATION_LIMIT));
    assert.equal(result.canViewFullOutput, true);
  });

  it('preserves text at the display limit', () => {
    const content = 'a'.repeat(TOOL_OUTPUT_DISPLAY_LIMIT);

    assert.deepEqual(prepareToolResultForDisplay(content), { content });
  });

  it('preserves ordinary structured output as pretty JSON', () => {
    const value = { message: 'hello', count: 2, enabled: true };

    assert.deepEqual(prepareToolResultForDisplay(value), {
      content: JSON.stringify(value, null, 2),
    });
  });

  it('preflights a large ordinary ASCII JSON string before truncating it', () => {
    const result = prepareToolResultForDisplay({ value: 'a'.repeat(10_000) });

    assert.match(result.content, /^\{\n  "value": "a+/);
    assert.match(result.notice ?? '', /Tool output truncated/);
  });

  it('omits structured output with an oversized key', () => {
    const result = prepareToolResultForDisplay({ ['k'.repeat(60_000)]: true });

    assert.match(result.notice ?? '', /too large/);
    assert.equal(result.content, '');
  });

  it('omits structured output whose escaping exceeds the serialization budget', () => {
    const result = prepareToolResultForDisplay({ value: '"'.repeat(30_000) });

    assert.match(result.notice ?? '', /too large/);
  });

  it('omits excessively wide structured previews', () => {
    const wide = Array.from({ length: 10_000 }, () => null);

    assert.match(prepareToolResultForDisplay(wide).notice ?? '', /too large/);
  });

  it('preserves generic falsy scalars and hides subagent falsy results', () => {
    assert.deepEqual(prepareToolResultForDisplay(false), { content: 'false' });
    assert.deepEqual(prepareToolResultForDisplay(0), { content: '0' });
    assert.equal(prepareSubagentResultForDisplay(false), null);
    assert.equal(prepareSubagentResultForDisplay(0), null);
    assert.equal(prepareSubagentResultForDisplay(null), null);
    assert.equal(prepareSubagentResultForDisplay(''), null);
  });

  it('keeps the truncation notice outside a cut Markdown fence', () => {
    const report = `\`\`\`sh\n${'some output\n'.repeat(300)}final line\n\`\`\``;
    const preview = prepareSubagentResultForDisplay(report);

    assert.ok(preview);
    assert.equal(
      preview.content,
      report.slice(0, TOOL_OUTPUT_TRUNCATION_LIMIT)
    );
    assert.match(preview.notice ?? '', /Tool output truncated/);
    assert.equal(preview.canViewFullOutput, true);
    assert.equal(prepareToolResultForPanel(report), report);
  });
});

describe('prepareToolResultForPanel', () => {
  it('preserves complete non-binary output', () => {
    const content = `${'build output\n'.repeat(1_000)}final test failure`;

    assert.equal(prepareToolResultForPanel(content), content);
  });

  it('omits binary-like output', () => {
    const content = `%PDF-1.7\n${'printable-pdf-stream'.repeat(100)}`;
    const result = prepareToolResultForPanel(content);

    assert.match(result, /binary tool output.+not displayed/i);
    assert.doesNotMatch(result, /%PDF|printable-pdf-stream/);
  });

  it('preserves complete safely serializable structured output', () => {
    const value = { output: `${'line\n'.repeat(1_000)}final test failure` };

    assert.equal(
      prepareToolResultForPanel(value),
      JSON.stringify(value, null, 2)
    );
    assert.match(prepareToolResultForPanel(value), /final test failure/);
  });

  it('preserves the tail of structured output beyond the preview size limit', () => {
    const value = [{ type: 'text', text: `${'line\n'.repeat(12_000)}tail` }];

    const preview = prepareToolResultForDisplay(value);
    assert.match(preview.notice ?? '', /too large/);
    assert.equal(preview.canViewFullOutput, true);
    assert.equal(
      prepareToolResultForPanel(value),
      JSON.stringify(value, null, 2)
    );
  });

  it('preserves text with NUL separators, including short paths', () => {
    for (const value of ['a.rs\0b.rs\0c.rs\0d.rs\0', 'a\t\0b\n\0c\r\0d\t\0']) {
      assert.equal(prepareToolResultForPanel(value), value);
      assert.equal(
        prepareToolResultForPanel({ value }),
        JSON.stringify({ value }, null, 2)
      );
      assert.deepEqual(prepareToolResultForDisplay(value), { content: value });
    }
  });

  it('still filters dense control bytes and PDFs in nested structured values', () => {
    for (const value of ['\0'.repeat(200), '%PDF-1.7\nbody']) {
      assert.match(
        prepareToolResultForPanel([{ value }]),
        /Binary tool output/
      );
      assert.match(
        prepareToolResultForDisplay([{ value }]).notice ?? '',
        /Binary tool output/
      );
    }
  });

  it('describes excessive nesting and allows more depth in the panel', () => {
    let value: JsonValue = 'tail';
    for (let depth = 0; depth < 21; depth += 1) {
      value = [value];
    }

    const preview = prepareToolResultForDisplay(value);
    assert.match(preview.notice ?? '', /nested too deeply/);
    assert.equal(preview.canViewFullOutput, true);
    assert.equal(
      prepareToolResultForPanel(value),
      JSON.stringify(value, null, 2)
    );

    for (let depth = 21; depth < 101; depth += 1) {
      value = [value];
    }

    assert.match(prepareToolResultForPanel(value), /nested too deeply/);
  });
});
