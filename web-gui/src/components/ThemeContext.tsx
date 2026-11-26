import React, { createContext, useContext, useEffect, useState } from 'react';

export type Theme = 'dark' | 'high-contrast';

interface ThemeContextValue {
  theme: Theme;
  toggleTheme: () => void;
  setTheme: (theme: Theme) => void;
}

const ThemeContext = createContext<ThemeContextValue>({
  theme: 'dark',
  toggleTheme: () => {},
  setTheme: () => {},
});

export const ThemeProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [theme, setThemeState] = useState<Theme>(() => {
    try {
      return sessionStorage.getItem('maos-theme') === 'high-contrast' ? 'high-contrast' : 'dark';
    } catch {
      return 'dark';
    }
  });

  const setTheme = (next: Theme) => {
    setThemeState(next);
    try {
      sessionStorage.setItem('maos-theme', next);
    } catch {
      // ignore storage failure
    }
  };

  const toggleTheme = () => {
    setTheme(theme === 'dark' ? 'high-contrast' : 'dark');
  };

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  return (
    <ThemeContext.Provider value={{ theme, toggleTheme, setTheme }}>
      {children}
    </ThemeContext.Provider>
  );
};

export function useTheme(): ThemeContextValue {
  return useContext(ThemeContext);
}
