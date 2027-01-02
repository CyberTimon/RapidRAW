import { useState } from 'react';
import { v4 as uuidv4 } from 'uuid';
import { useTranslation } from 'react-i18next';
import { Plus, Trash2, Save, X, Check } from 'lucide-react';
import Dropdown, { OptionItem } from '../../ui/Dropdown';

interface NamedPreset {
  id: string;
  name: string;
}

interface ExportPresetsListProps<T extends NamedPreset, B extends string> {
  presets: Array<T>;
  currentSettings: Omit<T, 'id' | 'name'>;
  onApplyPreset: (preset: T) => void;
  onPresetsChange: (presets: Array<T>) => void;
  builtIns?: Array<OptionItem<B>>;
  builtIn?: B;
  onApplyBuiltIn?: (id: B) => void;
  disabled?: boolean;
}

export default function ExportPresetsList<T extends NamedPreset, B extends string = string>({
  presets,
  currentSettings,
  onApplyPreset,
  onPresetsChange,
  builtIns = [],
  builtIn,
  onApplyBuiltIn,
  disabled = false,
}: ExportPresetsListProps<T, B>) {
  const { t } = useTranslation();
  const [isCreating, setIsCreating] = useState(false);
  const [newPresetName, setNewPresetName] = useState('');
  const [selectedPresetId, setSelectedPresetId] = useState<string>('');
  const [isSaved, setIsSaved] = useState(false);

  const handleSelect = (id: string) => {
    const preset = presets.find((p) => p.id === id);
    setSelectedPresetId(preset ? id : '');
    if (preset) {
      onApplyPreset(preset);
    } else {
      onApplyBuiltIn?.(id as B);
    }
  };

  const handleSavePreset = () => {
    if (!newPresetName.trim()) return;

    const newPreset = {
      id: uuidv4(),
      name: newPresetName.trim(),
      ...currentSettings,
    } as T;

    onPresetsChange([...presets, newPreset]);

    setSelectedPresetId(newPreset.id);
    setIsCreating(false);
    setNewPresetName('');
  };

  const isDefault = selectedPresetId.startsWith('default-');

  const handleOverwritePreset = () => {
    if (!selectedPresetId || isDefault) return;

    onPresetsChange(presets.map((p) => (p.id === selectedPresetId ? { ...p, ...currentSettings } : p)));

    setIsSaved(true);
    setTimeout(() => {
      setIsSaved(false);
    }, 1500);
  };

  const handleDeletePreset = () => {
    if (!selectedPresetId) return;

    onPresetsChange(presets.filter((p) => p.id !== selectedPresetId));
    setSelectedPresetId('');
  };

  const dropdownOptions: Array<OptionItem<string>> = [
    ...builtIns,
    ...presets.map((preset, index) => ({
      label: preset.name,
      value: preset.id,
      separator: index === 0 && builtIns.length > 0,
    })),
  ];

  return (
    <>
      {!isCreating ? (
        <div className="flex flex-wrap gap-2">
          <Dropdown
            value={selectedPresetId || builtIn || ''}
            onChange={handleSelect}
            options={dropdownOptions}
            placeholder={t('ui.exportPresets.placeholder')}
            disabled={disabled}
            className="min-w-28 flex-1"
          />

          <div className="flex gap-2">
            <button
              onClick={() => setIsCreating(true)}
              disabled={disabled}
              className="p-2 bg-surface hover:bg-card-active rounded-md text-text-primary transition-colors disabled:opacity-50"
              data-tooltip={t('ui.exportPresets.saveAsNewTooltip')}
            >
              <Plus size={18} />
            </button>

            {selectedPresetId && !isDefault && (
              <>
                <button
                  onClick={handleOverwritePreset}
                  disabled={isSaved || disabled}
                  className={`p-2 bg-surface hover:bg-card-active rounded-md transition-colors ${
                    isSaved ? 'text-green-500' : 'text-text-secondary'
                  }`}
                  data-tooltip={isSaved ? t('ui.exportPresets.savedTooltip') : t('ui.exportPresets.overwriteTooltip')}
                >
                  {isSaved ? <Check size={18} /> : <Save size={18} />}
                </button>
                <button
                  onClick={handleDeletePreset}
                  disabled={disabled}
                  className="p-2 bg-surface hover:bg-red-500/20 hover:text-red-500 rounded-md text-text-secondary transition-colors"
                  data-tooltip={t('ui.exportPresets.deleteTooltip')}
                >
                  <Trash2 size={18} />
                </button>
              </>
            )}
          </div>
        </div>
      ) : (
        <div className="flex gap-2 items-center animate-in fade-in slide-in-from-top-1 duration-200">
          <input
            autoFocus
            type="text"
            placeholder={t('ui.exportPresets.presetNamePlaceholder')}
            value={newPresetName}
            onChange={(e) => setNewPresetName(e.target.value)}
            className="grow min-w-0 bg-bg-primary border border-surface rounded-md p-2 text-sm text-text-primary focus:ring-accent focus:border-accent"
            onKeyDown={(e) => e.key === 'Enter' && handleSavePreset()}
          />
          <button
            onClick={handleSavePreset}
            disabled={!newPresetName.trim()}
            className="p-2 bg-accent text-button-text rounded-md hover:bg-accent/90 disabled:opacity-50 disabled:cursor-not-allowed"
          >
            <Save size={18} />
          </button>
          <button
            onClick={() => setIsCreating(false)}
            className="p-2 bg-surface text-text-secondary rounded-md hover:bg-card-active"
          >
            <X size={18} />
          </button>
        </div>
      )}
    </>
  );
}
