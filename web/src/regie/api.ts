// Le client de l'API de Call : JSON, erreurs avec leur statut. Une session expirée (401) renvoie à
// la connexion du Core.
export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

export async function api<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  let res: Response;
  try {
    res = await fetch(path, {
      method,
      credentials: 'same-origin',
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, 'Le serveur ne répond pas');
  }
  if (res.status === 401) location.reload();
  if (!res.ok) {
    const t = (await res.text()).trim();
    // Une page d'erreur (du Core qui relaie) n'est pas un message.
    const msg = t && !t.startsWith('<') ? t : res.status >= 502 ? 'Call ne répond pas' : `Erreur ${res.status}`;
    throw new ApiError(res.status, msg);
  }
  const text = await res.text();
  return (text ? JSON.parse(text) : undefined) as T;
}

/** Une heure locale « 20:55 ». */
export function hm(ms: number | null | undefined): string {
  if (!ms) return '';
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

/** « 20:55 » aujourd'hui, sinon « 10/12 20:55 ». */
export function when(ms: number | null | undefined): string {
  if (!ms) return '';
  const d = new Date(ms);
  const t = new Date();
  const same = d.toDateString() === t.toDateString();
  return same ? hm(ms) : `${String(d.getDate()).padStart(2, '0')}/${String(d.getMonth() + 1).padStart(2, '0')} ${hm(ms)}`;
}

export function dur(secs: number): string {
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}
