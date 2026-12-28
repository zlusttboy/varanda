export class HttpError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** Texto obrigatório, sem espaços nas pontas e com tamanho limitado. */
export function text(value: unknown, field: string, max: number): string {
  const clean = typeof value === 'string' ? value.trim() : '';
  if (!clean) throw new HttpError(400, `Preencha o campo ${field}.`);
  if (clean.length > max) throw new HttpError(400, `O campo ${field} aceita até ${max} caracteres.`);
  return clean;
}

/** Inteiro positivo opcional: ausente vira null, qualquer outra coisa é recusada. */
export function optionalCount(value: unknown, field: string): number | null {
  if (value === undefined || value === null) return null;
  if (!Number.isSafeInteger(value) || (value as number) < 1) {
    throw new HttpError(400, `O campo ${field} precisa ser um número maior que zero.`);
  }
  return value as number;
}
