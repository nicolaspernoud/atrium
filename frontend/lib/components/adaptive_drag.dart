import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

/// Grey highlight for drop targets, readable in both light and dark modes.
Color dropHighlightColor(BuildContext context, {bool strong = false}) {
  final bool dark = Theme.of(context).brightness == Brightness.dark;
  return dark
      ? Colors.grey[strong ? 700 : 800]!
      : Colors.grey[strong ? 300 : 200]!;
}

/// The scroll offset, in pixels per frame (positive to scroll down), that a
/// list should apply for a smooth edge auto-scroll while [location] is
/// dragged near the top or bottom edge of its [rect] viewport.
///
/// Returns `null` when [location] is not close enough to any edge. The speed
/// ramps from zero at [edge] distance to [maxSpeed] at (or beyond) the edge.
double? dragAutoScrollOffset(
  Offset location,
  Rect rect, {
  double edge = 64,
  double maxSpeed = 4,
}) {
  final double topDist = location.dy - rect.top;
  final double bottomDist = rect.bottom - location.dy;
  if (topDist < edge) {
    return -maxSpeed * math.min(1.0, math.max(0.0, 1.0 - topDist / edge));
  }
  if (bottomDist < edge) {
    return maxSpeed * math.min(1.0, math.max(0.0, 1.0 - bottomDist / edge));
  }
  return null;
}

/// How long a mouse pointer must rest, with the button held, before
/// drag-and-drop mode engages. Without this, a mouse press that moves even a
/// pixel (a click with hand jitter) would start dragging the file.
const Duration kMouseDragHoldDelay = Duration(milliseconds: 100);

/// How far (logical pixels) a resting mouse pointer may drift before the
/// pending drag is cancelled. The default mouse hit slop is only 1px, which
/// is too tight to hold still, so this is wider to tolerate small jitters.
const double kMouseDragHoldSlop = 18.0;

/// A [LongPressDraggable] that waits for the pointer to rest before the drag
/// starts, for both touch and mouse pointers. This keeps touch drags working
/// as scroll gestures and prevents a mouse click with slight jitter from
/// accidentally dragging a file; a deliberate drag needs a brief hold.
class AdaptiveDraggable<T extends Object> extends LongPressDraggable<T> {
  const AdaptiveDraggable({
    super.key,
    required super.child,
    required super.data,
    required super.feedback,
    super.onDragStarted,
    super.onDragUpdate,
    super.onDragEnd,
    super.onDraggableCanceled,
    super.hitTestBehavior,
    super.rootOverlay,
  });

  @override
  DelayedMultiDragGestureRecognizer createRecognizer(
      GestureMultiDragStartCallback onStart) {
    return _AdaptiveDragGestureRecognizer(delay: delay)
      ..onStart = (Offset position) {
        final Drag? result = onStart(position);
        if (result != null && hapticFeedbackOnStart) {
          HapticFeedback.selectionClick();
        }
        return result;
      };
  }
}

class _AdaptiveDragGestureRecognizer extends DelayedMultiDragGestureRecognizer {
  _AdaptiveDragGestureRecognizer({super.delay});

  @override
  MultiDragPointerState createNewPointerState(PointerDownEvent event) {
    if (event.kind == PointerDeviceKind.mouse) {
      // A mouse press must rest for [kMouseDragHoldDelay] before drag mode
      // engages, so a click with a slight jitter does not start dragging.
      return _LongPressMultiDragPointerState(
        event.position,
        kMouseDragHoldDelay,
        event.kind,
        gestureSettings,
        hitSlop: kMouseDragHoldSlop,
      );
    }
    return _LongPressMultiDragPointerState(
      event.position,
      delay,
      event.kind,
      gestureSettings,
    );
  }
}

/// Requires the pointer to be held still for the delay before the drag
/// starts, so that touch drags keep working as scroll gestures and a mouse
/// click with slight jitter does not start a drag.
class _LongPressMultiDragPointerState extends MultiDragPointerState {
  _LongPressMultiDragPointerState(
    super.initialPosition,
    this.delay,
    super.kind,
    super.gestureSettings, {
    this.hitSlop,
  }) {
    _timer = Timer(delay, _delayPassed);
  }

  final Duration delay;

  /// Overrides [computeHitSlop] for this pointer, e.g. to tolerate more
  /// movement while a mouse rests before the drag starts.
  final double? hitSlop;

  Timer? _timer;
  GestureMultiDragStartCallback? _starter;

  void _delayPassed() {
    _timer = null;
    if (_starter != null) {
      _starter!(initialPosition);
      _starter = null;
    } else {
      resolve(GestureDisposition.accepted);
    }
  }

  void _ensureTimerStopped() {
    _timer?.cancel();
    _timer = null;
  }

  @override
  void accepted(GestureMultiDragStartCallback starter) {
    if (_timer == null) {
      starter(initialPosition);
    } else {
      _starter = starter;
    }
  }

  @override
  void checkForResolutionAfterMove() {
    if (_timer == null) {
      // Accepted by the arena but the drag has not started yet
      return;
    }
    if (pendingDelta!.distance >
        (hitSlop ?? computeHitSlop(kind, gestureSettings))) {
      resolve(GestureDisposition.rejected);
      _ensureTimerStopped();
    }
  }

  @override
  void rejected() {
    _ensureTimerStopped();
    super.rejected();
  }

  @override
  void dispose() {
    _ensureTimerStopped();
    super.dispose();
  }
}
