import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { X3 } from '../src/devices.ts';
import { TaskFeedback, taskStage } from '../src/task-feedback.ts';
import type { Screen } from '../src/session.ts';
import { Element } from './fake-dom.ts';

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('document', { createElement: (tag: string) => new Element(tag) });
  vi.stubGlobal('matchMedia', () => ({ matches: false }));
});
afterEach(() => { vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); });

it('keeps the real task stable and rotates only secondary copy after a meaningful delay', () => {
  const feedback = new TaskFeedback();
  const node = feedback.update(taskStage({ kind: 'checking' }, X3)) as unknown as Element;
  const [status, aside] = node.children;
  expect((feedback.announcement as unknown as Element).attributes.get('role')).toBe('status');
  expect(aside).toBeInstanceOf(Element);
  if (!(status instanceof Element) || !(aside instanceof Element)) throw new Error('Missing feedback paragraphs');
  expect(aside.attributes.get('aria-live')).toBe('off');
  const accurate = status.textContent;
  vi.advanceTimersByTime(11999);
  expect(aside.textContent).toBe('');
  expect(feedback.update(taskStage({ kind: 'checking' }, X3))).toBe(node);
  vi.advanceTimersByTime(1);
  const first = aside.textContent;
  expect(first).not.toBe('');
  vi.advanceTimersByTime(12000);
  expect(aside.textContent).not.toBe(first);
  expect(status.textContent).toBe(accurate);
  expect(accurate).not.toMatch(/%|\d+ s/);
});

it('leaves normal short operations quiet and discards old phase timers', () => {
  const feedback = new TaskFeedback();
  const node = feedback.update('Reading the layout.') as unknown as Element;
  vi.advanceTimersByTime(5000);
  feedback.update('Checking the firmware.');
  vi.advanceTimersByTime(7000);
  expect(node.querySelector('.task-aside')?.textContent).toBe('');
  feedback.update(null);
  vi.advanceTimersByTime(60000);
  expect(vi.getTimerCount()).toBe(0);
  expect(node.querySelector('.task-aside')?.textContent).toBe('');
});

it('disconnect/page exit stops copy even if the same task renders again', () => {
  const feedback = new TaskFeedback();
  const node = feedback.update('Checking.') as unknown as Element;
  vi.advanceTimersByTime(12000);
  feedback.stop();
  feedback.update('Checking.');
  vi.advanceTimersByTime(60000);
  expect(node.querySelector('.task-aside')?.textContent).toBe('');
  expect(vi.getTimerCount()).toBe(0);
});

it('reduced motion shows a single delayed line without cycling', () => {
  vi.stubGlobal('matchMedia', () => ({ matches: true }));
  const feedback = new TaskFeedback();
  const node = feedback.update('Checking.') as unknown as Element;
  vi.advanceTimersByTime(12000);
  expect(node.querySelector('.task-aside')?.textContent).toMatch(/\S/);
  expect(vi.getTimerCount()).toBe(0);
});

it.each<Screen>([
  { kind: 'connecting' }, { kind: 'summary', survey: undefined! },
  { kind: 'consent', survey: undefined! }, { kind: 'error', problem: { code: 'not-found' } },
  { kind: 'checking', settling: true }, { kind: 'starting', survey: undefined!, secondsLeft: 20 },
  { kind: 'done', survey: undefined!, restarted: true },
])('has no rotating feedback for $kind or settlement', (screen) => expect(taskStage(screen, X3)).toBeNull());
