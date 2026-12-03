interface Token {
  text: string;
}

type Language =
  | 'bg'
  | 'cs'
  | 'da'
  | 'de'
  | 'el'
  | 'en'
  | 'es'
  | 'et'
  | 'fi'
  | 'fr'
  | 'hr'
  | 'hu'
  | 'it'
  | 'lt'
  | 'lv'
  | 'mt'
  | 'nl'
  | 'pl'
  | 'pt'
  | 'ro'
  | 'ru'
  | 'sk'
  | 'sl'
  | 'sv'
  | 'uk';

const COMMON_WORDS: Record<Language, string> = {
  bg: 'и на да е не се в това че за от с ще аз но как',
  cs: 'je to se na že ne jsem co tak jak ale by mi já jsme',
  da: 'og at det er jeg ikke på har vi du med den for så til',
  de: 'und ich das ist nicht die der du wir sie es ein mit auch aber haben',
  el: 'και το να η ο είναι δεν που τα με θα για από στο τι αυτό',
  en: 'the and you that is it this to of what have we was so but not',
  es: 'el la que de y es no en lo un una por pero con para los',
  et: 'ja on see et ei ma mina aga kui oli siis nii ka me te',
  fi: 'ja on se että ei mä minä tämä kun niin mutta oli sitten vaan me',
  fr: 'le la les et je est de que pas un une vous ce on il',
  hr: 'i je da se na ne u to su za kao sam ali što ja ti',
  hu: 'a az és hogy nem is egy ez van de meg csak már mint ami itt',
  it: 'il che di è non la e un una per sono ma con questo ho io',
  lt: 'ir kad yra aš ne tai į su bet kaip man jis mes jūs čia tik',
  lv: 'un ir ka es ne tas ar bet kā man uz par mēs jūs to vai',
  mt: 'u li ta fi huwa hija jien mhux dan din kien għal',
  nl: 'de het een en ik je is dat niet van wat we maar ook hebben zijn',
  pl: 'i nie to w się na jest że z co tak jak ale do po mi',
  pt: 'o que de não é a um uma eu você isso com para os mas está',
  ro: 'și de la în că nu este e o un pe cu ce să mai am',
  ru: 'и в не на я что это с он как а но вы так мы все',
  sk: 'je to sa na že nie som čo tak ako ale by mi ja sme',
  sl: 'in je da se na ne v to pa so za kot ki sem ali tudi',
  sv: 'och att det är jag en som inte på har vi du med den för så',
  uk: 'і в не на я що це з як а але ми так ви він та',
};

const UNIVERSAL_FILLERS = [
  /^u+h+m*$/,
  /^e+r+m+$/,
  /^e+h+m+$/,
  /^[äö]+h+m*$/,
  /^e+u+h+$/,
  /^h+m+$/,
  /^m{2,}$/,
  /^([aeiouyäöüåøæăâîēāīūōаеэыуоиъюяαεηιουωmмμ])\1{2,}$/u,
];

const LANGUAGE_FILLERS: Partial<Record<Language, Array<RegExp>>> = {
  bg: [/^ъ{2,}$/, /^м{2,}$/],
  cs: [/^e{2,}$/, /^e+m+$/],
  da: [/^[øæ]+h+m*$/],
  el: [/^ε{2,}$/, /^ε+μ+$/],
  en: [/^u+m+$/, /^e+r$/],
  es: [/^e+m+$/],
  et: [/^e{2,}$/, /^ö{2,}$/],
  fi: [/^ö{2,}h*$/],
  fr: [/^h+e+u+$/, /^h+u+m+$/],
  hr: [/^e{2,}$/],
  hu: [/^ö{2,}$/],
  it: [/^e+m+$/],
  lt: [/^e{2,}$/],
  lv: [/^ē{2,}$/],
  mt: [/^e{2,}$/],
  nl: [/^e+h+$/],
  pl: [/^y{2,}$/, /^e{2,}$/, /^e+m+$/],
  pt: [/^h+ã+$/, /^a+h+n+$/, /^h+u+m+$/],
  ro: [/^ă{2,}$/, /^î{2,}$/],
  ru: [/^э+м*$/, /^м{2,}$/],
  sk: [/^e{2,}$/, /^e+m+$/],
  sl: [/^e{2,}$/],
  sv: [/^[eö]+h+m*$/],
  uk: [/^е{2,}$/, /^м{2,}$/],
};

const OPTIONAL_COMMAS = new Set<Language>(['da', 'en', 'es', 'fr', 'it', 'mt', 'nl', 'pt', 'sv']);

const MIN_EVIDENCE = 4;
const EVIDENCE_SHARE = 0.04;
const RUNNER_UP_MARGIN = 1.25;
const SENTENCE_END = /[.!?…]+$/;
const CLAUSE_END = /[,;:–—]+$/;

const LANGUAGE_WORDS = Object.entries(COMMON_WORDS).map(
  ([language, words]) => [language as Language, new Set(words.split(' '))] as const,
);

const bare = (text: string) =>
  text
    .normalize('NFC')
    .toLocaleLowerCase()
    .replace(/[^\p{L}]/gu, '');

export const detectLanguage = (tokens: Array<Token>): Language | null => {
  const words = tokens.map((token) => bare(token.text)).filter(Boolean);
  const scores = LANGUAGE_WORDS.map(
    ([language, common]) => [language, words.reduce((sum, word) => sum + (common.has(word) ? 1 : 0), 0)] as const,
  ).sort((a, b) => b[1] - a[1]);
  const [best, runnerUp] = scores;
  const isConfident =
    best[1] >= Math.max(MIN_EVIDENCE, words.length * EVIDENCE_SHARE) && best[1] >= runnerUp[1] * RUNNER_UP_MARGIN;
  return isConfident ? best[0] : null;
};

const fillersFor = (language: Language | null) => [
  ...UNIVERSAL_FILLERS,
  ...((language && LANGUAGE_FILLERS[language]) || []),
];

const capitalized = (text: string) => text.charAt(0).toLocaleUpperCase() + text.slice(1);

const startsSentence = (previous: Token | undefined) => !previous || SENTENCE_END.test(previous.text);

export const withoutFillers = <T extends Token>(
  tokens: Array<T>,
  language: Language | null = detectLanguage(tokens),
): Array<T> => {
  const fillers = fillersFor(language);
  const dropsFlankingComma = !!language && OPTIONAL_COMMAS.has(language);
  const isFiller = (token: T) => {
    const word = bare(token.text);
    return word.length > 0 && fillers.some((pattern) => pattern.test(word));
  };
  const kept: Array<T> = [];
  let capitalizeNext = false;
  for (const token of tokens) {
    if (!isFiller(token)) {
      kept.push(capitalizeNext ? { ...token, text: capitalized(token.text) } : token);
      capitalizeNext = false;
      continue;
    }
    const previous = kept.at(-1);
    const ending = SENTENCE_END.exec(token.text)?.[0];
    if (previous && ending && !SENTENCE_END.test(previous.text)) {
      kept[kept.length - 1] = { ...previous, text: previous.text.replace(CLAUSE_END, '') + ending };
    } else if (dropsFlankingComma && previous && CLAUSE_END.test(token.text) && CLAUSE_END.test(previous.text)) {
      kept[kept.length - 1] = { ...previous, text: previous.text.replace(CLAUSE_END, '') };
    }
    if (startsSentence(previous) && token.text.charAt(0) !== token.text.charAt(0).toLocaleLowerCase()) {
      capitalizeNext = true;
    }
  }
  return kept;
};
