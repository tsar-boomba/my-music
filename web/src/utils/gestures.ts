import { type KeyboardEvent as ReactKeyboardEvent, useCallback, useEffect, useRef } from 'react';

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

/** Scrolled inside, a touch is for scrolling back up */
const scrolledUp = (from: Element, to: Element) => {
	for (let el: Element | null = from; el && el !== to.parentElement; el = el.parentElement) {
		if (el.scrollTop > 0) return true;
	}
	return false;
};

/** Modals on touch screens close when pulled down from the top of what they show */
export const useModalSwipe = () =>
	useEffect(() => {
		let drag: { inner: HTMLElement; content: HTMLElement; x: number; y: number; dy: number; t: number; v: number } | null =
			null;
		let pulling = false;

		const onStart = (e: TouchEvent) => {
			drag = null;
			pulling = false;
			if (e.touches.length > 1) return;
			const target = e.target as Element;
			const content = target.closest<HTMLElement>('.mantine-Modal-content');
			const inner = content?.closest<HTMLElement>('.mantine-Modal-inner');
			if (!content || !inner || target.closest(IGNORE) || scrolledUp(target, content)) return;
			const t = e.touches[0];
			drag = { inner, content, x: t.clientX, y: t.clientY, dy: 0, t: e.timeStamp, v: 0 };
		};

		const onMove = (e: TouchEvent) => {
			if (!drag) return;
			const t = e.touches[0];
			const dx = t.clientX - drag.x;
			const dy = t.clientY - drag.y;
			if (!pulling) {
				if (Math.max(Math.abs(dx), Math.abs(dy)) < LOCK) return;
				// Only down, anything else is the modal's own
				if (dy < Math.abs(dx)) {
					drag = null;
					return;
				}
				pulling = true;
			}
			if (e.cancelable) e.preventDefault();
			const dt = e.timeStamp - drag.t;
			if (dt > 0) drag = { ...drag, v: (dy - drag.dy) / dt, dy, t: e.timeStamp };
			slide(drag.inner, `translateY(${Math.max(dy, 0)}px)`);
		};

		const onEnd = (e: TouchEvent) => {
			if (e.type === 'touchend' && e.touches.length) return;
			const was = drag;
			drag = null;
			if (!was || !pulling) return;
			pulling = false;
			if (e.cancelable) e.preventDefault();
			const { inner, content, dy } = was;
			// Held still before letting go, it's not a flick
			const v = e.timeStamp - was.t > 100 ? 0 : was.v;
			if (e.type === 'touchend' && v >= 0 && (dy > content.offsetHeight / 4 || dy > 120 || v > 0.4)) {
				slide(inner, 'translateY(100dvh)', true);
				inner.parentElement?.querySelector<HTMLElement>('.mantine-Modal-overlay')?.click();
				// One that won't close on a tap outside comes back
				window.setTimeout(() => inner.isConnected && slide(inner, '', true), 400);
			} else slide(inner, '', true);
		};

		document.addEventListener('touchstart', onStart, { passive: true });
		document.addEventListener('touchmove', onMove, { passive: false });
		document.addEventListener('touchend', onEnd);
		document.addEventListener('touchcancel', onEnd);
		return () => {
			document.removeEventListener('touchstart', onStart);
			document.removeEventListener('touchmove', onMove);
			document.removeEventListener('touchend', onEnd);
			document.removeEventListener('touchcancel', onEnd);
		};
	}, []);

/** Enter and space press what isn't a real button */
export const pressKeys = (e: ReactKeyboardEvent<HTMLElement>) => {
	if (e.target !== e.currentTarget || (e.key !== 'Enter' && e.key !== ' ')) return;
	e.preventDefault();
	e.currentTarget.click();
};
