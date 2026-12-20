/** Keeping a page in step with the adapter when it restarts (call during component setup). */
import { untrack } from "svelte";
import { device } from "./device.svelte";

/** Calls `f` (untracked) whenever the adapter restarted while the component is shown. */
export function onRestart(f: () => void) {
  let seen = device.boots;
  $effect(() => {
    const boots = device.boots;
    if (boots === seen) return;
    seen = boots;
    untrack(f);
  });
}

/** Reports a form's unsaved changes: a new firmware does not reload the page under them. */
export function trackDirty(key: string, dirty: () => boolean) {
  $effect(() => {
    device.setDirty(key, dirty());
    return () => device.setDirty(key, false);
  });
}
