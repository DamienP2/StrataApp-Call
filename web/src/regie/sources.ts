// Les sources à choisir pour un retour ou la matrice : celles que propose le Routage du Core. Lues à
// l'ouverture de la page, puis toutes les 5 s.
import { useEffect, useState } from 'react';
import { toast, type DropOption } from '@strata/ui';
import { api } from './api';

interface Choice {
  key: string;
  label: string;
}

export interface Sources {
  picture: Choice[];
  sound: Choice[];
}

export function useSources(can: boolean): Sources {
  const [v, setV] = useState<Sources>({ picture: [], sound: [] });
  useEffect(() => {
    if (!can) return;
    let alive = true;
    const load = () => {
      if (document.visibilityState !== 'visible') return;
      api<Sources>('GET', '/api/sources').then(
        (x) => alive && setV((o) => (JSON.stringify(o) === JSON.stringify(x) ? o : x)),
        () => undefined,
      );
    };
    load();
    const t = setInterval(load, 5000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [can]);
  return v;
}

/** Donne sa source à une entrée (`<n>`, `a<n>`, `mx`) : le même lien que dans le Routage. */
export function link(input: string, source: string) {
  api('POST', `/api/sources/${input}`, { source }).catch((e: Error) => toast(e.message, 'error'));
}

/** Les choix d'une entrée : aucun, les sources, et celle en place même si elle n'est plus proposée. */
export function choices(list: Choice[], none: string, key: string, label: string | null): DropOption[] {
  const out: DropOption[] = [{ value: '', label: none }, ...list.map((x) => ({ value: x.key, label: x.label }))];
  if (key && !list.some((x) => x.key === key)) out.push({ value: key, label: label || key });
  return out;
}
