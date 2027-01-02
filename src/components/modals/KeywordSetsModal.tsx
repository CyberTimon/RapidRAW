import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Plus, Trash2, X } from 'lucide-react';
import Button from '../ui/Button';
import Dropdown from '../ui/Dropdown';
import Input from '../ui/Input';
import Shortcut from '../ui/Shortcut';
import { KeywordSet } from '../../types/organize';
import { activeKeywordSet, useOrganizeStore } from '../../store/useOrganizeStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { KEYBIND_DEFINITIONS, formatShortcut, getEffectiveCombo } from '../../utils/keyboardUtils';
import { KEYWORD_SET_SHORTCUTS, keywordLabel, keywordLeaf, sortKeywordSet } from '../../utils/keywords';
import KeywordField from '../panel/library/KeywordField';
import LibraryModalFrame from './LibraryModalFrame';

const slotCombo = (slot: number, keybinds: Record<string, string[]> | undefined, osPlatform: string) => {
  const def = KEYBIND_DEFINITIONS.find((entry) => entry.action === `keyword_set_${slot + 1}`);
  const combo = def ? getEffectiveCombo(def, keybinds, osPlatform) : [];
  return combo.length > 0 ? formatShortcut(combo, osPlatform) : undefined;
};

const padded = (set: KeywordSet): KeywordSet => ({
  name: set.name,
  keywords: sortKeywordSet(
    Array.from(
      { length: Math.max(KEYWORD_SET_SHORTCUTS, set.keywords.length) },
      (_, index) => set.keywords[index] ?? [],
    ),
  ),
});

const trimmed = (keywords: KeywordSet['keywords']) =>
  keywords.filter((keyword, index) => index < KEYWORD_SET_SHORTCUTS || keyword.length > 0);

export default function KeywordSetsModal() {
  const { t } = useTranslation();
  const keybinds = useSettingsStore((state) => state.appSettings?.keybinds);
  const osPlatform = useSettingsStore((state) => state.osPlatform);
  const isOpen = useOrganizeStore((state) => state.isKeywordSetsOpen);
  const setOrganize = useOrganizeStore((state) => state.setOrganize);
  const [sets, setSets] = useState<Array<KeywordSet>>([]);
  const [active, setActive] = useState(0);

  useEffect(() => {
    if (!isOpen) return;
    const settings = useSettingsStore.getState().appSettings;
    const stored = settings?.keywordSets;
    if (stored && stored.length > 0) {
      setSets(stored.map(padded));
      setActive(Math.min(settings?.activeKeywordSet ?? 0, stored.length - 1));
    } else {
      setSets([padded({ ...activeKeywordSet(), name: t('library.keywording.setName', { number: 1 }) })]);
      setActive(0);
    }
  }, [isOpen, t]);

  const close = () => setOrganize({ isKeywordSetsOpen: false });

  const save = () => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (appSettings) {
      const keywordSets = sets.map((set, index) => ({
        name: set.name.trim() || t('library.keywording.setName', { number: index + 1 }),
        keywords: trimmed(set.keywords),
      }));
      void handleSettingsChange({ ...appSettings, keywordSets, activeKeywordSet: active });
    }
    close();
  };

  const current = sets[active];

  const updateCurrent = (update: (set: KeywordSet) => KeywordSet) =>
    setSets((all) => all.map((set, index) => (index === active ? update(set) : set)));

  const setSlot = (slot: number, keyword: Array<string>) =>
    updateCurrent((set) => ({
      ...set,
      keywords: set.keywords.map((existing, index) => (index === slot ? keyword : existing)),
    }));

  const addSet = () => {
    setSets((all) => [
      ...all,
      padded({ name: t('library.keywording.setName', { number: all.length + 1 }), keywords: [] }),
    ]);
    setActive(sets.length);
  };

  const deleteSet = () => {
    setSets((all) => all.filter((_, index) => index !== active));
    setActive((index) => Math.max(0, index - 1));
  };

  return (
    <LibraryModalFrame
      isOpen={isOpen}
      onClose={close}
      title={t('library.keywording.sets.title')}
      footer={
        <>
          <Button
            className="bg-bg-primary shadow-transparent hover:bg-bg-primary text-white shadow-none"
            onClick={close}
            variant="ghost"
          >
            {t('library.keywording.sets.cancel')}
          </Button>
          <Button onClick={save}>{t('library.keywording.sets.save')}</Button>
        </>
      }
    >
      {current && (
        <div className="space-y-4">
          <div className="flex items-center gap-2">
            <Dropdown
              className="flex-1"
              options={sets.map((set, index) => ({
                value: index,
                label: set.name || t('library.keywording.setName', { number: index + 1 }),
              }))}
              value={active}
              onChange={setActive}
              triggerClassName="bg-bg-primary"
            />
            <button
              onClick={addSet}
              className="p-2 rounded-md text-text-secondary hover:text-text-primary hover:bg-bg-primary"
              data-tooltip={t('library.keywording.sets.newSet')}
            >
              <Plus size={16} />
            </button>
            <button
              onClick={deleteSet}
              disabled={sets.length <= 1}
              className="p-2 rounded-md text-text-secondary hover:text-red-400 hover:bg-bg-primary disabled:opacity-30"
              data-tooltip={t('library.keywording.sets.deleteSet')}
            >
              <Trash2 size={16} />
            </button>
          </div>
          <Input
            value={current.name}
            onChange={(e) => updateCurrent((set) => ({ ...set, name: e.target.value }))}
            onKeyDown={(e) => e.stopPropagation()}
            placeholder={t('library.keywording.sets.name')}
            bgClassName="bg-bg-primary"
          />
          <div className="space-y-1.5">
            {current.keywords.map((keyword, slot) => (
              <div key={`${active}-${slot}`} className="flex items-center gap-3 h-8">
                <div className="w-14 shrink-0 flex">
                  <Shortcut keys={slotCombo(slot, keybinds, osPlatform)} />
                </div>
                {keyword.length > 0 ? (
                  <div
                    className="flex-1 min-w-0 flex items-center justify-between gap-2 bg-bg-primary rounded-md px-2 py-1.5"
                    data-tooltip={keywordLabel(keyword)}
                  >
                    <span className="text-xs text-text-primary truncate">
                      {keywordLeaf(keyword)}
                      {keyword.length > 1 && (
                        <span className="text-text-tertiary">{` — ${keyword.slice(0, -1).join(' › ')}`}</span>
                      )}
                    </span>
                    <button
                      onClick={() => setSlot(slot, [])}
                      className="text-text-secondary hover:text-text-primary shrink-0"
                      data-tooltip={t('library.keywording.sets.clear')}
                    >
                      <X size={12} />
                    </button>
                  </div>
                ) : (
                  <KeywordField
                    className="flex-1 min-w-0 bg-bg-primary border border-transparent focus-within:border-accent rounded-md px-2 py-1.5"
                    onSubmit={(path) => setSlot(slot, path)}
                    placeholder={t('library.keywording.sets.slot', { number: slot + 1 })}
                  />
                )}
              </div>
            ))}
          </div>
        </div>
      )}
    </LibraryModalFrame>
  );
}
