const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
const active = new Map();

// Motion is limited to opacity in the text viewport, preserving complete row geometry.
export function transition(element, frames, duration = 160) {
  active.get(element)?.cancel();
  active.delete(element);
  if (reducedMotion.matches || !element.animate) return Promise.resolve();
  const animation = element.animate(frames, { duration, easing: 'cubic-bezier(.2, .7, .2, 1)' });
  active.set(element, animation);
  return animation.finished.catch(() => {}).finally(() => {
    if (active.get(element) === animation) active.delete(element);
  });
}

export function revealText(element) {
  void transition(element, [{ opacity: .65 }, { opacity: 1 }], 150);
}

reducedMotion.addEventListener('change', () => {
  if (reducedMotion.matches) {
    for (const animation of active.values()) animation.cancel();
    active.clear();
  }
});
