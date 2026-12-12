import { useState } from 'react';
import { Circle, Group, Line, Rect } from 'react-konva';
import type { KonvaEventObject } from 'konva/lib/Node';
import { Adjustments } from '../../../../utils/adjustments';
import type { CenterMarker } from '../../../../store/useEditorStore';

interface Point {
  x: number;
  y: number;
}

interface CenterMarkerContour {
  midpoint: number;
  roundness: number;
  oval?: number;
  angle?: number;
}

export interface CenterMarkerShapePatch {
  midpoint?: number;
  oval?: number;
  angle?: number;
}

interface CenterMarkerConfig {
  keys: [keyof Adjustments, keyof Adjustments];
  section: 'details' | 'effects';
  getContour(adjustments: Adjustments): CenterMarkerContour;
  toAdjustments?(patch: CenterMarkerShapePatch): Partial<Adjustments>;
}

export const CENTER_MARKERS: Record<CenterMarker, CenterMarkerConfig> = {
  vignette: {
    keys: ['vignetteCenterX', 'vignetteCenterY'],
    section: 'effects',
    getContour: (adjustments) => ({
      midpoint: adjustments.vignetteMidpoint ?? 50,
      roundness: adjustments.vignetteRoundness ?? 0,
      oval: adjustments.vignetteOval ?? 0,
      angle: adjustments.vignetteAngle ?? 0,
    }),
    toAdjustments: ({ midpoint, oval, angle }) => ({
      ...(midpoint !== undefined && { vignetteMidpoint: midpoint }),
      ...(oval !== undefined && { vignetteOval: oval }),
      ...(angle !== undefined && { vignetteAngle: angle }),
    }),
  },
  // Centré has a fixed falloff in shader.wgsl (midpoint 0.4, circular).
  centre: {
    keys: ['centréX', 'centréY'],
    section: 'details',
    getContour: () => ({ midpoint: 40, roundness: 0 }),
  },
};

interface CenterMarkerShapeProps {
  pos: Point;
  imageWidth: number;
  imageHeight: number;
  midpoint: number;
  roundness: number;
  oval?: number;
  angle?: number;
  zoomScale: number;
  onMove(pos: Point): void;
  onReset(): void;
  onReshape?(patch: CenterMarkerShapePatch): void;
  onDragStateChange(isDragging: boolean): void;
  onHoverChange(isHovered: boolean): void;
  onTouchInteraction(): void;
}

const CONTOUR_SEGMENTS = 96;
const MAX_STRETCH = Math.sqrt(3);
// The oval handles sit halfway along the long axis: on the contour they land on the
// image's edges, which are out of reach when the photo fills the view.
const OVAL_HANDLE_REACH = 0.5;

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

// Mirrors the vignette distance in apply_vignette_at (shader.wgsl).
class VignetteFrame {
  private readonly exponent: number;
  private readonly aspect: number;
  readonly stretch: number;
  readonly along: Point;
  readonly across: Point;

  constructor(
    private readonly pos: Point,
    private readonly width: number,
    private readonly height: number,
    roundness: number,
    oval: number,
    angle: number,
  ) {
    this.exponent = Math.max(0.05, 1 - roundness / 100);
    this.aspect = height / width;
    this.stretch = Math.sqrt(1 + 2 * clamp(oval / 100, 0, 1));
    const radians = (angle * Math.PI) / 180;
    this.along = { x: Math.cos(radians), y: -Math.sin(radians) };
    this.across = { x: Math.sin(radians), y: Math.cos(radians) };
  }

  toScreen(qa: number, qc: number): Point {
    const rx = qa * this.along.x + qc * this.across.x;
    const ry = (qa * this.along.y + qc * this.across.y) / this.aspect;
    const ux = Math.sign(rx) * Math.abs(rx) ** (1 / this.exponent);
    const uy = Math.sign(ry) * Math.abs(ry) ** (1 / this.exponent);
    return { x: this.pos.x + (ux * this.width) / 2, y: this.pos.y + (uy * this.height) / 2 };
  }

  fromScreen(p: Point): Point {
    const ux = (p.x - this.pos.x) / (this.width / 2);
    const uy = (p.y - this.pos.y) / (this.height / 2);
    return {
      x: Math.sign(ux) * Math.abs(ux) ** this.exponent,
      y: Math.sign(uy) * Math.abs(uy) ** this.exponent * this.aspect,
    };
  }

  contour(mid: number): number[] {
    const points: number[] = [];
    for (let i = 0; i <= CONTOUR_SEGMENTS; i++) {
      const t = (i / CONTOUR_SEGMENTS) * 2 * Math.PI;
      const p = this.toScreen(2 * mid * Math.cos(t) * this.stretch, (2 * mid * Math.sin(t)) / this.stretch);
      points.push(p.x, p.y);
    }
    return points;
  }
}

const wrapAngle = (degrees: number) => degrees - 180 * Math.round(degrees / 180);

export default function CenterMarkerShape({
  pos,
  imageWidth,
  imageHeight,
  midpoint,
  roundness,
  oval = 0,
  angle = 0,
  zoomScale,
  onMove,
  onReset,
  onReshape,
  onDragStateChange,
  onHoverChange,
  onTouchInteraction,
}: CenterMarkerShapeProps) {
  // Keeps the dragged oval handle under the pointer when the angle wraps past ±90.
  const [flipped, setFlipped] = useState(false);
  const px = (screenPx: number) => screenPx / zoomScale;
  const arm = px(10);
  const gap = px(4);

  const lineProps = {
    stroke: 'white',
    strokeWidth: px(1.5),
    shadowColor: 'black',
    shadowBlur: 3,
    shadowOpacity: 0.7,
    listening: false,
    perfectDrawEnabled: false,
  };

  const setCursor = (e: KonvaEventObject<MouseEvent>, cursor: string) => {
    const stage = e.target.getStage();
    if (stage) stage.container().style.cursor = cursor;
  };

  const hasImage = imageWidth > 0 && imageHeight > 0;
  const frame = hasImage ? new VignetteFrame(pos, imageWidth, imageHeight, roundness, oval, angle) : null;
  const mid = midpoint / 100;

  const handleProps = (cursor: string) => ({
    draggable: true,
    onMouseDown: (e: KonvaEventObject<MouseEvent>) => (e.cancelBubble = true),
    onTouchStart: (e: KonvaEventObject<TouchEvent>) => {
      e.cancelBubble = true;
      onTouchInteraction();
    },
    onDragStart: () => onDragStateChange(true),
    onDragEnd: () => onDragStateChange(false),
    onMouseEnter: (e: KonvaEventObject<MouseEvent>) => {
      setCursor(e, cursor);
      onHoverChange(true);
    },
    onMouseLeave: (e: KonvaEventObject<MouseEvent>) => {
      setCursor(e, '');
      onHoverChange(false);
    },
    shadowColor: 'black',
    shadowBlur: 4,
    shadowOpacity: 0.6,
    stroke: 'white',
    strokeWidth: px(1.5),
  });

  const handleOvalDrag = (side: 1 | -1) => (e: KonvaEventObject<DragEvent>) => {
    if (!frame || !onReshape) return;
    const v = frame.fromScreen(e.target.position());
    const dist = Math.hypot(v.x, v.y);
    if (dist < 1e-6) return;
    const facing = side * (flipped ? -1 : 1);
    const raw = (Math.atan2(-v.y, v.x) * 180) / Math.PI + (facing < 0 ? 180 : 0);
    const wrapped = wrapAngle(raw);
    const nextAngle = Math.round(wrapped);
    const turned = Math.abs(Math.round((raw - wrapped) / 180)) % 2 === 1;
    const stretch = mid > 1e-4 ? clamp(dist / (2 * mid * OVAL_HANDLE_REACH), 1, MAX_STRETCH) : 1;
    const nextOval = Math.round(((stretch * stretch - 1) / 2) * 100);
    const nextFlipped = turned ? !flipped : flipped;
    const next = new VignetteFrame(pos, imageWidth, imageHeight, roundness, nextOval, nextAngle);
    const end = side * (nextFlipped ? -1 : 1);
    e.target.position(next.toScreen(end * 2 * mid * OVAL_HANDLE_REACH * next.stretch, 0));
    if (nextFlipped !== flipped) setFlipped(nextFlipped);
    onReshape({ oval: nextOval, angle: nextAngle });
  };

  const handleScaleDrag = (side: 1 | -1) => (e: KonvaEventObject<DragEvent>) => {
    if (!frame || !onReshape) return;
    const v = frame.fromScreen(e.target.position());
    const qc = Math.abs(v.x * frame.across.x + v.y * frame.across.y);
    const nextMidpoint = Math.round(clamp((qc * frame.stretch) / 2, 0, 1) * 100);
    e.target.position(frame.toScreen(0, (side * 2 * (nextMidpoint / 100)) / frame.stretch));
    onReshape({ midpoint: nextMidpoint });
  };

  const ovalEnds = ([1, -1] as const).map((side) => ({
    side,
    at: frame?.toScreen(side * (flipped ? -1 : 1) * 2 * mid * OVAL_HANDLE_REACH * frame.stretch, 0),
    axisEnd: frame?.toScreen(side * (flipped ? -1 : 1) * 2 * mid * frame.stretch, 0),
  }));
  const scaleEnds = ([1, -1] as const).map((side) => ({
    side,
    at: frame?.toScreen(0, (side * 2 * mid) / frame.stretch),
  }));
  const handleSize = px(9);

  return (
    <>
      {frame && (
        <Line {...lineProps} points={frame.contour(mid)} dash={[px(4), px(4)]} opacity={0.6} strokeWidth={px(1)} />
      )}
      {frame && onReshape && (
        <>
          {ovalEnds.map(({ side, axisEnd }) => (
            <Line key={`axis-${side}`} {...lineProps} points={[pos.x, pos.y, axisEnd!.x, axisEnd!.y]} opacity={0.35} />
          ))}
          {scaleEnds.map(({ side, at }) => (
            <Rect
              key={`scale-${side}`}
              x={at!.x}
              y={at!.y}
              width={handleSize}
              height={handleSize}
              offsetX={handleSize / 2}
              offsetY={handleSize / 2}
              rotation={-angle}
              fill="rgba(0, 0, 0, 0.35)"
              {...handleProps('nesw-resize')}
              onDragMove={handleScaleDrag(side)}
              onDblClick={() => onReshape({ midpoint: 50 })}
              onDblTap={() => onReshape({ midpoint: 50 })}
            />
          ))}
          {ovalEnds.map(({ side, at }) => (
            <Circle
              key={`oval-${side}`}
              x={at!.x}
              y={at!.y}
              radius={px(5.5)}
              fill="white"
              {...handleProps('grab')}
              onDragMove={handleOvalDrag(side)}
              onDblClick={() => onReshape({ oval: 0, angle: 0 })}
              onDblTap={() => onReshape({ oval: 0, angle: 0 })}
            />
          ))}
        </>
      )}
      <Group
        x={pos.x}
        y={pos.y}
        draggable
        onMouseDown={(e: KonvaEventObject<MouseEvent>) => (e.cancelBubble = true)}
        onTouchStart={(e: KonvaEventObject<TouchEvent>) => {
          e.cancelBubble = true;
          onTouchInteraction();
        }}
        onDblClick={onReset}
        onDblTap={onReset}
        onDragStart={() => onDragStateChange(true)}
        onDragEnd={() => onDragStateChange(false)}
        onDragMove={(e: KonvaEventObject<DragEvent>) => onMove({ x: e.target.x(), y: e.target.y() })}
        onMouseEnter={(e: KonvaEventObject<MouseEvent>) => {
          setCursor(e, 'move');
          onHoverChange(true);
        }}
        onMouseLeave={(e: KonvaEventObject<MouseEvent>) => {
          setCursor(e, '');
          onHoverChange(false);
        }}
      >
        <Circle radius={px(14)} fill="black" opacity={0.01} />
        <Circle
          radius={px(7)}
          stroke="white"
          strokeWidth={px(2)}
          shadowColor="black"
          shadowBlur={4}
          shadowOpacity={0.6}
          listening={false}
        />
        <Circle radius={px(1.5)} fill="white" listening={false} />
        <Line {...lineProps} points={[-arm - gap, 0, -gap - px(3), 0]} />
        <Line {...lineProps} points={[gap + px(3), 0, arm + gap, 0]} />
        <Line {...lineProps} points={[0, -arm - gap, 0, -gap - px(3)]} />
        <Line {...lineProps} points={[0, gap + px(3), 0, arm + gap]} />
      </Group>
    </>
  );
}
