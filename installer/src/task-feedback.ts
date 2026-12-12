import type { TargetProfile } from './device-registry.ts';
import type { Screen } from './session.ts';

const PHRASES = ['Newt has its nose in a book.', 'A little newt. A little patience.', 'A quiet moment between chapters.'];

// Stages follow completed session milestones, never a clock or a guessed total.
export function taskStage(screen: Screen, device: TargetProfile): string | null {
  if (screen.settling) return null;
  switch (screen.kind) {
    case 'connecting':
      switch (screen.stage) {
        case 'opening': return `Connecting to your ${device.shortName}.`;
        case 'layout': return 'Connected. Reading the storage layout.';
        case 'records': return 'Storage layout recognised. Reading the firmware records.';
        default: return null; // The browser's picker is still open.
      }
    case 'checking': return 'Checking the firmware that stays. Nothing has been written.';
    case 'writing':
      switch (screen.step) {
        case 'write': return 'Writing the new firmware to the spare.';
        case 'check': return 'Write finished. Checking the new firmware.';
        case 'select': return 'New firmware verified. Setting it to start.';
        case 'restart': return `New firmware selected. Restarting your ${device.shortName}.`;
      }
    default: return null;
  }
}

// Keep announcements separate from the redrawn page. Transfer callbacks do
// not restart the delay, and only the secondary copy rotates.
export class TaskFeedback {
  readonly element = document.createElement('div');
  readonly announcement = document.createElement('p');
  readonly #status = document.createElement('p');
  readonly #aside = document.createElement('p');
  #stage: string | null = null;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #phrase = 0;
  #announceTimer: ReturnType<typeof setTimeout> | undefined;

  constructor() {
    this.element.className = 'task-feedback';
    this.announcement.setAttribute('role', 'status');
    this.announcement.className = 'task-announcement';
    this.#aside.className = 'quiet task-aside';
    this.#aside.setAttribute('aria-live', 'off');
    this.element.append(this.#status, this.#aside);
  }

  update(stage: string | null): HTMLElement | null {
    if (stage !== this.#stage) {
      this.stop();
      this.#stage = stage;
      this.#status.textContent = stage ?? '';
      if (stage) this.#announceTimer = setTimeout(() => { this.announcement.textContent = stage; }, 0);
      else this.announcement.textContent = '';
      this.#aside.textContent = '';
      this.#phrase = 0;
      if (stage) this.#timer = setTimeout(() => this.#rotate(), 12000);
    }
    return stage ? this.element : null;
  }

  // Keep the stage so an unrelated render cannot revive a disconnected task.
  stop(): void {
    clearTimeout(this.#timer);
    clearTimeout(this.#announceTimer);
    this.#timer = undefined;
    this.#aside.textContent = '';
  }

  #rotate(): void {
    this.#aside.textContent = PHRASES[this.#phrase++ % PHRASES.length]!;
    // Reduced motion gets one quiet line, without recurring visual changes.
    if (!globalThis.matchMedia?.('(prefers-reduced-motion: reduce)').matches)
      this.#timer = setTimeout(() => this.#rotate(), 12000);
  }
}
