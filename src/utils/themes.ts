import { Theme } from '../types/settings';

export interface ThemeProps {
  cssVariables: any;
  id: Theme;
  name: string;
  splashImage: string;
}

export const THEMES: Array<ThemeProps> = [
  {
    id: Theme.Dark,
    name: 'settings.themes.dark',
    splashImage: '/splash-dark.jpg',
    cssVariables: {
      '--app-bg-primary': 'rgb(24, 24, 24)',
      '--app-bg-secondary': 'rgb(35, 35, 35)',
      '--app-surface': 'rgb(28, 28, 28)',
      '--app-card-active': 'rgb(43, 43, 43)',
      '--app-button-text': 'rgb(0, 0, 0)',
      '--app-text-primary': 'rgb(232, 234, 237)',
      '--app-text-secondary': 'rgb(158, 158, 158)',
      '--app-accent': 'rgb(255, 255, 255)',
      '--app-border-color': 'rgb(45, 45, 45)',
      '--app-hover-color': 'rgb(255, 255, 255)',
      '--app-menu-hover': 'rgb(24, 24, 24)',
      '--app-color-scheme': 'dark',
    },
  },
  {
    id: Theme.Light,
    name: 'settings.themes.light',
    splashImage: '/splash-light.jpg',
    cssVariables: {
      '--app-bg-primary': 'rgb(238, 238, 238)',
      '--app-bg-secondary': 'rgb(255, 255, 255)',
      '--app-surface': 'rgb(236, 236, 236)',
      '--app-card-active': 'rgb(250, 250, 250)',
      '--app-button-text': 'rgb(255, 255, 255)',
      '--app-text-primary': 'rgb(20, 20, 20)',
      '--app-text-secondary': 'rgb(90, 90, 90)',
      '--app-accent': 'rgb(176, 114, 80)',
      '--app-border-color': 'rgb(212, 212, 212)',
      '--app-hover-color': 'rgb(176, 114, 80)',
      '--app-menu-hover': 'rgb(220, 220, 220)',
      '--app-color-scheme': 'light',
    },
  },
  {
    id: Theme.Grey,
    name: 'settings.themes.grey',
    splashImage: '/splash-grey.jpg',
    cssVariables: {
      '--app-bg-primary': 'rgb(112, 112, 112)',
      '--app-bg-secondary': 'rgb(118, 118, 118)',
      '--app-surface': 'rgb(108, 108, 108)',
      '--app-card-active': 'rgb(133, 133, 133)',
      '--app-button-text': 'rgb(45, 45, 45)',
      '--app-text-primary': 'rgb(250, 250, 250)',
      '--app-text-secondary': 'rgb(200, 200, 200)',
      '--app-accent': 'rgb(220, 220, 220)',
      '--app-border-color': 'rgb(138, 138, 138)',
      '--app-hover-color': 'rgb(220, 220, 220)',
      '--app-menu-hover': 'rgb(124, 124, 124)',
      '--app-color-scheme': 'dark',
    },
  },
];

export const DEFAULT_THEME_ID = Theme.Dark;

const SYSTEM_THEME_ID = Theme.System;

export const systemThemeQuery = () => window.matchMedia('(prefers-color-scheme: light)');

export const resolveThemeId = (themeId: string | undefined | null): Theme => {
  if (themeId && themeId !== SYSTEM_THEME_ID) return themeId as Theme;
  const prefersLight = systemThemeQuery().matches;
  if (themeId === SYSTEM_THEME_ID && prefersLight) return Theme.Light;
  if (themeId === SYSTEM_THEME_ID) return Theme.Dark;
  return (themeId as Theme) || DEFAULT_THEME_ID;
};
