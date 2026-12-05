import { useCallback, useEffect, useRef } from 'react';

/** Moved this far, a touch picks its axis and keeps it */
const LOCK = 10;
/** Held this long without moving, it's a long press */
const LONG_PRESS_MS = 450;
/** Touches starting this close to the left edge are for going back */
export const EDGE = 24;

export type Axis = 'x' | 'y';

export type Swipe = {
	axis: Axis;
	dx: number;
	dy: number;
	/** px per ms, along the axis */
	v: number;
	/** Where the touch started */
	target: Element;
	/** The element swiped on */
	el: HTMLElement;
};

type Options = {
	/** Axes this element claims, the other is left to scrolling */
	axes: Axis[];
	onMove?: (swipe: Swipe) => void;
	onEnd?: (swipe: Swipe) => void;
	onLongPress?: (target: Element) => void;
	/** Only from the left edge, past any safe area, for going back. Others leave those touches be */
	edge?: boolean;
	disabled?: boolean;
};

/** A short buzz where the device can */
export const buzz = () => navigator.vibrate?.(10);

/** Ignored: drag handles, the scrubber, anything that handles its own touches */
const IGNORE = '[data-no-swipe], [data-rfd-drag-handle-draggable-id], input, textarea';

/** The current touch began at the edge, set before anything inside sees it */
let edgeTouch = false;

/**
 * Touch-only swipes and long presses, so mouse use is untouched.
 * Returns a ref for the element
 */
export const useSwipe = (options: Options) => {
	const opts = useRef(options);
	opts.current = options;
	const cleanup = useRef<() => void>(undefined);

	const ref = useCallback((el: HTMLElement | null) => {
		cleanup.current?.();
		cleanup.current = undefined;
		if (!el) return;

		let start: { x: number; y: number; target: Element } | null = null;
		let axis: Axis | null = null;
		let last = { pos: 0, t: 0, v: 0 };
		let timer: number | undefined;
		// Whatever the touch did, the click after it shouldn't happen
		let handled = false;

		const swipe = (t: Touch): Swipe => ({
			axis: axis!,
			dx: t.clientX - start!.x,
			dy: t.clientY - start!.y,
			v: last.v,
			target: start!.target,
			el,
		});

		const onStart = (e: TouchEvent) => {
			const { disabled, edge, onLongPress } = opts.current;
			window.clearTimeout(timer);
			// A second finger calls off a press, but not a swipe already going
			if (e.touches.length > 1) {
				if (!axis) start = null;
				return;
			}
			start = null;
			axis = null;
			handled = false;
			if (edge) edgeTouch = false;
			if (disabled) return;
			const t = e.touches[0];
			const target = e.target as Element;
			if (target.closest(IGNORE)) return;
			if (edge) {
				if (t.clientX > EDGE + parseFloat(getComputedStyle(el).paddingLeft)) return;
				edgeTouch = true;
			} else if (edgeTouch) return;
			start = { x: t.clientX, y: t.clientY, target };
			if (onLongPress) {
				timer = window.setTimeout(() => {
					handled = true;
					start = null;
					buzz();
					onLongPress(target);
				}, LONG_PRESS_MS);
			}
		};

		const onMove = (e: TouchEvent) => {
			if (!start) return;
			const t = e.touches[0];
			const dx = t.clientX - start.x;
			const dy = t.clientY - start.y;
			if (!axis) {
				if (Math.max(Math.abs(dx), Math.abs(dy)) < LOCK) return;
				window.clearTimeout(timer);
				const picked: Axis = Math.abs(dx) > Math.abs(dy) ? 'x' : 'y';
				if (!opts.current.axes.includes(picked)) {
					start = null;
					return;
				}
				axis = picked;
				handled = true;
				last = { pos: picked === 'x' ? dx : dy, t: e.timeStamp, v: 0 };
			}
			// Ours now, not the page's to scroll
			if (e.cancelable) e.preventDefault();
			const pos = axis === 'x' ? dx : dy;
			const dt = e.timeStamp - last.t;
			if (dt > 0) last = { pos, t: e.timeStamp, v: (pos - last.pos) / dt };
			opts.current.onMove?.(swipe(t));
		};

		const onEnd = (e: TouchEvent) => {
			// Done once the last finger lifts
			if (e.type === 'touchend' && e.touches.length) return;
			window.clearTimeout(timer);
			if (handled && e.cancelable) e.preventDefault();
			if (start && axis) {
				// Held still before letting go, it's not a flick
				if (e.timeStamp - last.t > 100) last.v = 0;
				const s = swipe(e.changedTouches[0]);
				// Cancelled goes back to where it was
				opts.current.onEnd?.(e.type === 'touchcancel' ? { ...s, dx: 0, dy: 0, v: 0 } : s);
			}
			start = null;
			axis = null;
			if (opts.current.edge) edgeTouch = false;
		};

		// A long press shouldn't bring up the system menu too
		const onContextMenu = (e: Event) => {
			if (handled || start) e.preventDefault();
		};

		// The edge goes first, so what's inside can tell it's taken
		const capture = !!opts.current.edge;
		el.addEventListener('touchstart', onStart, { passive: true, capture });
		el.addEventListener('touchmove', onMove, { passive: false });
		el.addEventListener('touchend', onEnd);
		el.addEventListener('touchcancel', onEnd);
		el.addEventListener('contextmenu', onContextMenu);
		cleanup.current = () => {
			window.clearTimeout(timer);
			el.removeEventListener('touchstart', onStart, { capture });
			el.removeEventListener('touchmove', onMove);
			el.removeEventListener('touchend', onEnd);
			el.removeEventListener('touchcancel', onEnd);
			el.removeEventListener('contextmenu', onContextMenu);
		};
	}, []);

	useEffect(() => () => cleanup.current?.(), []);
	return ref;
};

/** Moves an element by hand, then eases it back or away */
export const slide = (el: HTMLElement | null | undefined, transform: string, ease = false) => {
	if (!el) return;
	el.style.transition = ease ? 'transform 200ms ease-out' : 'none';
	el.style.transform = transform;
};
