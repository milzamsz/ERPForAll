/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// SPDX expression evaluator and npm licence policy checker for the documentation site.

function tokens(expr) {
  const raw = expr.replace(/\(/g, ' ( ').replace(/\)/g, ' ) ').trim().split(/\s+/);
  const out = [];
  for (let i = 0; i < raw.length; i++) {
    const t = raw[i];
    if (raw[i + 1] === 'WITH' && raw[i + 2] !== undefined) {
      out.push(`${t} WITH ${raw[i + 2]}`);
      i += 2;
    } else {
      out.push(t);
    }
  }
  return out;
}

export function satisfies(expr, allowed) {
  if (typeof expr !== 'string' || expr.trim() === '') throw new Error('empty licence expression');
  const ts = tokens(expr);
  let i = 0;
  const parseOr = () => {
    let v = parseAnd();
    while (ts[i] === 'OR') {
      i++;
      const r = parseAnd();
      v = v || r;
    }
    return v;
  };
  const parseAnd = () => {
    let v = parseAtom();
    while (ts[i] === 'AND') {
      i++;
      const r = parseAtom();
      v = v && r;
    }
    return v;
  };
  const parseAtom = () => {
    const t = ts[i++];
    if (t === '(') {
      const v = parseOr();
      if (ts[i++] !== ')') throw new Error(`unbalanced parentheses in licence ${JSON.stringify(expr)}`);
      return v;
    }
    if (t === undefined || t === ')' || t === 'AND' || t === 'OR') {
      throw new Error(`cannot parse licence ${JSON.stringify(expr)}`);
    }
    return allowed.has(t);
  };
  const v = parseOr();
  if (i !== ts.length) throw new Error(`cannot parse licence ${JSON.stringify(expr)}`);
  return v;
}

export function check({ production, devOnly, prodPackages, allPackages, vendored }) {
  const prod = new Set(production);
  const dev = new Set([...production, ...devOnly]);
  const problems = [];
  const judge = (p, set, kind) => {
    try {
      if (!satisfies(p.licence, set)) {
        problems.push(`${p.name}@${p.versions.join(',')}: licence ${JSON.stringify(p.licence)} is not allowed for a ${kind} dependency`);
      }
    } catch (e) {
      problems.push(`${p.name}@${p.versions.join(',')}: ${e.message}`);
    }
  };
  const prodNames = new Set(prodPackages.map((p) => `${p.name}@${p.versions.join(',')}`));
  for (const p of prodPackages) judge(p, prod, 'production');
  for (const p of allPackages) {
    if (!prodNames.has(`${p.name}@${p.versions.join(',')}`)) judge(p, dev, 'dev');
  }
  for (const v of vendored) judge(v, prod, 'vendored (production)');
  return problems;
}
