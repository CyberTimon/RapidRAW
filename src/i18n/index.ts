import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { platform } from '@tauri-apps/plugin-os';
import { formatKeyCode } from '../utils/keyboardUtils';

import en from './locales/en.json';
import gb from './locales/gb.json';
import de from './locales/de.json';
import zhCN from './locales/zh-CN.json';
import zhTW from './locales/zh-TW.json';
import pl from './locales/pl.json';
import es from './locales/es.json';
import fr from './locales/fr.json';
import it from './locales/it.json';
import pt from './locales/pt.json';
import ja from './locales/ja.json';
import ko from './locales/ko.json';
import ru from './locales/ru.json';
import uk from './locales/uk.json';
import ca from './locales/ca.json';
import nl from './locales/nl.json';
import cs from './locales/cs.json';
import lt from './locales/lt.json';
import sv from './locales/sv.json';
import vi from './locales/vi.json';
import arEG from './locales/ar-EG.json';
import tr from './locales/tr.json';

const osPlatform = (() => {
  try {
    return platform();
  } catch (_error) {
    return '';
  }
})();

i18n.use(initReactI18next).init({
  resources: {
    en: { translation: en },
    gb: { translation: gb },
    de: { translation: de },
    'zh-CN': { translation: zhCN },
    'zh-TW': { translation: zhTW },
    pl: { translation: pl },
    es: { translation: es },
    fr: { translation: fr },
    it: { translation: it },
    pt: { translation: pt },
    ja: { translation: ja },
    ko: { translation: ko },
    ru: { translation: ru },
    uk: { translation: uk },
    ca: { translation: ca },
    nl: { translation: nl },
    cs: { translation: cs },
    lt: { translation: lt },
    sv: { translation: sv },
    vi: { translation: vi },
    'ar-EG': { translation: arEG },
    tr: { translation: tr },
  },
  lng: 'en',
  fallbackLng: 'en',
  returnEmptyString: false,
  interpolation: {
    escapeValue: false,
    defaultVariables: { alt: formatKeyCode('alt', osPlatform) },
  },
});
