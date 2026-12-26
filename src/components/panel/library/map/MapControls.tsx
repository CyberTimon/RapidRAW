import React, { useState } from 'react';
import { Maximize2, Layers, Image as ImageIcon, MapPinOff, Undo2, Plus, Minus } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { MAP_LAYERS, MapLayerConfig, MapStyle } from './mapPins';

export interface MapControlsProps {
  onFitBounds: () => void;
  onZoomIn: () => void;
  onZoomOut: () => void;
  tileStyle: MapStyle;
  onTileStyleChange: (style: MapStyle) => void;
  showThumbnailCards: boolean;
  onToggleThumbnailCards: () => void;
  isDockOpen: boolean;
  onToggleDock: () => void;
  unlocatedCount: number;
  canUndo?: boolean;
  onUndo?: () => void;
}

export const MapControls: React.FC<MapControlsProps> = React.memo(
  ({
    onFitBounds,
    onZoomIn,
    onZoomOut,
    tileStyle,
    onTileStyleChange,
    showThumbnailCards,
    onToggleThumbnailCards,
    isDockOpen,
    onToggleDock,
    unlocatedCount,
    canUndo,
    onUndo,
  }) => {
    const [showMenu, setShowMenu] = useState(false);
    const { t } = useTranslation();

    return (
      <div className="absolute top-4 right-4 z-[1000] flex flex-col items-end gap-2">
        <button
          onClick={onToggleDock}
          className={`w-9 h-9 rounded-lg border flex items-center justify-center shadow-lg backdrop-blur-sm transition active:scale-95 relative ${
            isDockOpen
              ? 'bg-accent/20 border-accent text-accent shadow-accent/20'
              : 'bg-surface/90 hover:bg-surface border-border-color/30 text-text-secondary hover:text-text-primary'
          }`}
          title={t('library.map.toggleDock', {
            defaultValue: 'Unlocated photos panel',
          })}
        >
          <MapPinOff className="w-4 h-4" />
          {unlocatedCount > 0 && (
            <span className="absolute -top-1.5 -right-1.5 bg-amber-500 text-black text-[9px] font-black px-1.5 py-0.2 rounded-full leading-tight shadow-md">
              {unlocatedCount > 99 ? '99+' : unlocatedCount}
            </span>
          )}
        </button>

        <button
          onClick={onUndo}
          disabled={!canUndo}
          className={`w-9 h-9 rounded-lg border flex items-center justify-center shadow-lg backdrop-blur-sm transition active:scale-95 ${
            canUndo
              ? 'bg-surface/90 hover:bg-surface border-border-color/30 text-text-primary hover:text-accent cursor-pointer'
              : 'bg-surface/50 border-border-color/20 text-text-secondary/40 cursor-not-allowed opacity-50'
          }`}
          title={
            canUndo
              ? t('library.map.undoTooltip', { defaultValue: 'Undo GPS change (Ctrl+Z)' })
              : t('library.map.undoDisabled', { defaultValue: 'No GPS changes to undo' })
          }
        >
          <Undo2 className="w-4 h-4" />
        </button>

        <button
          onClick={onFitBounds}
          className="w-9 h-9 rounded-lg bg-surface/90 hover:bg-surface border border-border-color/30 text-text-secondary hover:text-text-primary flex items-center justify-center shadow-lg backdrop-blur-sm transition active:scale-95"
          title={t('library.map.fitBounds', { defaultValue: 'Fit all photos in view' })}
        >
          <Maximize2 className="w-4 h-4" />
        </button>

        <button
          onClick={onZoomIn}
          className="w-9 h-9 rounded-lg bg-surface/90 hover:bg-surface border border-border-color/30 text-text-secondary hover:text-text-primary flex items-center justify-center shadow-lg backdrop-blur-sm transition active:scale-95"
          title={t('library.map.zoomIn', { defaultValue: 'Zoom in' })}
        >
          <Plus className="w-4 h-4" />
        </button>

        <button
          onClick={onZoomOut}
          className="w-9 h-9 rounded-lg bg-surface/90 hover:bg-surface border border-border-color/30 text-text-secondary hover:text-text-primary flex items-center justify-center shadow-lg backdrop-blur-sm transition active:scale-95"
          title={t('library.map.zoomOut', { defaultValue: 'Zoom out' })}
        >
          <Minus className="w-4 h-4" />
        </button>

        <button
          onClick={onToggleThumbnailCards}
          className={`w-9 h-9 rounded-lg border flex items-center justify-center shadow-lg backdrop-blur-sm transition active:scale-95 ${
            showThumbnailCards
              ? 'bg-accent/20 border-accent text-accent shadow-accent/20'
              : 'bg-surface/90 hover:bg-surface border-border-color/30 text-text-secondary hover:text-text-primary'
          }`}
          title={
            showThumbnailCards
              ? t('library.map.cardsActive', {
                  defaultValue: 'Photo thumbnail cards active (click for compact pins)',
                })
              : t('library.map.pinsActive', { defaultValue: 'Compact pins active (click for photo cards)' })
          }
        >
          <ImageIcon className="w-4 h-4" />
        </button>

        <div className="relative">
          <button
            onClick={() => setShowMenu((prev) => !prev)}
            className={`w-9 h-9 rounded-lg border flex items-center justify-center shadow-lg backdrop-blur-sm transition active:scale-95 ${
              showMenu
                ? 'bg-accent border-accent text-button-text'
                : 'bg-surface/90 hover:bg-surface border-border-color/30 text-text-secondary hover:text-text-primary'
            }`}
            title={t('library.map.styleSelector', { defaultValue: 'Select map style' })}
          >
            <Layers className="w-4 h-4" />
          </button>

          {showMenu && (
            <div className="absolute right-0 top-11 w-44 bg-surface/95 border border-border-color/40 rounded-xl shadow-2xl p-1.5 flex flex-col gap-1 backdrop-blur-md z-[1001]">
              <span className="text-[10px] font-semibold uppercase tracking-wider text-text-secondary px-2 py-1">
                {t('library.map.mapStyle', { defaultValue: 'Map Style' })}
              </span>
              {(Object.values(MAP_LAYERS) as MapLayerConfig[]).map((layer) => (
                <button
                  key={layer.id}
                  onClick={() => {
                    onTileStyleChange(layer.id);
                    setShowMenu(false);
                  }}
                  className={`flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-xs transition text-left ${
                    tileStyle === layer.id
                      ? 'bg-accent/20 text-accent border border-accent/40 font-medium'
                      : 'text-text-primary hover:bg-hover-color border border-transparent'
                  }`}
                >
                  <span>{layer.icon}</span>
                  <span>{layer.label}</span>
                </button>
              ))}
            </div>
          )}
        </div>
      </div>
    );
  },
);
