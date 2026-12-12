import { useCallback } from 'react';
import { useShallow } from 'zustand/react/shallow';
import Waveform from './Waveform';
import { Adjustments } from '../../../utils/adjustments';
import { useEditorStore } from '../../../store/useEditorStore';
import { useWaveformControls } from '../../../hooks/useWaveformControls';

interface ConnectedWaveformProps {
  setDisplayMode(mode: string): void;
  setAdjustments(value: (prev: Adjustments) => Adjustments): void;
  theme?: string;
}

export default function ConnectedWaveform({ setDisplayMode, setAdjustments, theme }: ConnectedWaveformProps) {
  const { hasWaveform, hasHistogram, activeWaveformChannel, showClipping, isVectorscopeSkin, skinStats } =
    useEditorStore(
      useShallow((state) => ({
        hasWaveform: !!state.waveform,
        hasHistogram: !!state.histogram?.red,
        activeWaveformChannel: state.activeWaveformChannel,
        showClipping: state.adjustments.showClipping || false,
        isVectorscopeSkin: state.isVectorscopeSkin,
        skinStats: state.skinScopeStats,
      })),
    );
  const { toggleVectorscopeSkin } = useWaveformControls();

  const onToggleClipping = useCallback(() => {
    setAdjustments((prev: Adjustments) => ({
      ...prev,
      showClipping: !prev.showClipping,
    }));
  }, [setAdjustments]);

  return (
    <Waveform
      hasWaveform={hasWaveform}
      hasHistogram={hasHistogram}
      displayMode={activeWaveformChannel || 'luma'}
      setDisplayMode={setDisplayMode}
      showClipping={showClipping}
      onToggleClipping={onToggleClipping}
      isVectorscopeSkin={isVectorscopeSkin}
      onToggleVectorscopeSkin={toggleVectorscopeSkin}
      skinStats={skinStats}
      theme={theme}
    />
  );
}
