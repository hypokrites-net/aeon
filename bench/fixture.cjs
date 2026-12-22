// SPDX-License-Identifier: 0BSD
// Manual offline smoke fixture. The automated Rust tests never launch processes.
const fs = require("node:fs");
const assert = require("node:assert/strict");
const [mode, prompt] = process.argv.slice(2);
const [file] = fs.readdirSync(".");
assert.deepEqual(fs.readdirSync("."), [file]);
assert.ok(prompt.includes(file));
const source = fs.readFileSync(file, "utf8");
console.log(mode, file);
fs.writeFileSync("usage.json", JSON.stringify({ output_tokens: 2, tokens: 10 }));
if (mode === "fail") process.exit(0);
assert.equal(mode, "solve");

const bodies = {
  compact: "return [v for i,v in enumerate(xs) if not i or xs[i-1]!=v]",
  balanced: "stack=[]\n    for c in s:\n        if c in '([': stack.append(c)\n        elif c in ')]' and (not stack or stack.pop()!=('(' if c==')' else '[')): return False\n    return not stack",
  transpose: "return list(map(list,zip(*rows)))",
  missing: "return next(i for i in range(1,len(xs)+2) if i not in xs)",
  histogram: "words=s.lower().split()\n    return {w:words.count(w) for w in words}",
  merge: "out=[]\n    for a,b in sorted(rows):\n        if out and a<=out[-1][1]: out[-1][1]=max(b,out[-1][1])\n        else: out.append([a,b])\n    return out",
  unpair: "return tuple(v.strip() for v in s.split('=',1)) if '=' in s else None",
  flatten: "return [y for v in xs for y in (flatten(v) if isinstance(v,list) else [v])]",
  fibonacci: "a,b:=0,1; for ;n>0;n-- { a,b=b,a+b }; return a",
  ones: "k:=0; for n>0 { k+=n&1; n>>=1 }; return k",
  reverse: "r:=0; for n!=0 { r=r*10+n%10; n/=10 }; return r",
  prime: "if n<2{return 0}; for i:=2;i*i<=n;i++ { if n%i==0{return 0} }; return 1",
  triangular: "if n<1{return 0}; return n*(n+1)/2",
  root: "i:=0; for (i+1)*(i+1)<=n {i++}; return i",
  zeros: "r:=0; for n>0 {n/=5;r+=n}; return r",
  clock: "return (n%1440+1440)%1440",
  digits: "int k=1; while(n/=10) k++; return k;",
  power: "return n>0 && !(n&(n-1));",
  parity: "return n%2!=0;",
  factor: "for(int i=2;i<=n;i++) if(n%i==0)return i; return n;",
  sumdigits: "int s=0; while(n){s+=n%10;n/=10;} return s<0?-s:s;",
  ceildiv: "return n/10+(n%10>0);",
  swapbyte: "return (n>>4)|((n&15)<<4);",
  leaf: "printf '%s\\n' \"${1##*/}\"",
  suffix: "if [[ $1 == *.* ]]; then echo \"${1##*.}\"; else echo; fi",
  lowercase: "printf '%s\\n' \"${1,,}\"",
  mask: "printf '%s\\n' \"${1//[0-9]/#}\"",
  prefix: "printf '%s\\n' \"${1%%:*}\"",
  canonical: "local s=$1; while [[ $s == */ && $s != / ]]; do s=${s%/}; done; printf '%s\\n' \"$s\"",
  decimal: "if [[ $1 =~ ^[0-9]+$ ]]; then echo yes; else echo no; fi",

  put: `row.extend(text.chars().skip(offset).chain(std::iter::repeat(' ')).take(width));`,
  oid: `matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())`,
  dollars: `let n = value.strip_prefix('$')?;
    if n.bytes().all(|b| b.is_ascii_digit() || b == b'.') { n.parse().ok() } else { None }`,
  ratio: `total.filter(|_| divisor > 0.).map(|n| n / divisor).filter(|n| n.is_finite())`,
  leap: "return year%4===0 && (year%100!==0 || year%400===0)",
  hamming: "return a.length===b.length ? [...a].filter((c,i)=>c!==b[i]).length : null",
  isogram: "const s=text.toLowerCase().replace(/[^a-z]/g,''); return new Set(s).size===s.length",
  raindrops: "return ((n%3?'':'Pling')+(n%5?'':'Plang')+(n%7?'':'Plong')) || String(n)",
  rotate: `return text.replace(/[a-z]/gi,c=>{
    const base=c<'a'?65:97;
    return String.fromCharCode(base+(c.charCodeAt(0)-base+shift%26+26)%26);
  })`,
};
if (source.includes("fn recognize(")) {
  fs.writeFileSync(file, source.replace("unwrap_or(file)", "unwrap_or(&lower)"));
} else {
  const name = source.match(/(?:(?:fn|function|def|func|int) )?(\w+)\(/)[1];
  assert.ok(bodies[name]);
  fs.writeFileSync(file, source.replace(/raise NotImplementedError|panic\("TODO"\)|return -999;|return 1$|todo!\(\)|throw Error\("TODO"\)/m, () => bodies[name]));
}
