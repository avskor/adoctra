// From desktop/ after cargo build --release -p spell-probe:
// node tools/spell-probe/catalog.mjs target/dictionaries-<40-digit Git revision>
// Use the unmodified GitHub source archive (LF line endings). Requires Node 20+.
import { readFileSync, readdirSync, existsSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';

const root = process.argv[2];
const revision = basename(root).match(/([a-f0-9]{40})$/)?.[1];
if (!revision) throw Error('Expected dictionaries-<commit>');
const files = readdirSync(root, {recursive:true}).map(s => s.replaceAll('\\', '/')).sort();
const notices = {
  de:'README_de_DE_frami.txt', pl_PL:'README_pl_PL.txt', eo: 'license-en.txt', es: 'README_hunspell_es.txt', fr_FR: 'dictionaries/README_dict_fr.txt',
  bg_BG: 'COPYING', cs_CZ: 'README_en.txt', id: 'README-dict.adoc',
  no: 'README_NO.txt', ro: 'README_EN.txt', sv_SE: 'LICENSE_en_US.txt',
  gug: 'description.xml', or_IN:null, pa_IN:null, sa_IN: null, sk_SK:'README_en.txt',
};
const labels = {
  de_DE_frami:'de-DE',de_AT_frami:'de-AT',de_CH_frami:'de-CH', 'be-official':'be-BY', 'ca-valencia':'ca-ES-valencia', 'gug':'gn-PY',
  'kmr_Latn':'ku-Latn', 'fr':'fr-FR'
};
const packages = [], legacy = [];
for (const aff of files.filter(x => x.endsWith('.aff'))) {
  const dic = aff.slice(0,-4)+'.dic';
  if (!existsSync(join(root,dic))) continue;
  const code = basename(dic,'.dic');
  if (['ru_RU','en_US'].includes(code)) continue; // compiled into the editor
  const folder = dirname(dic);
  const base = folder.split('/')[0];
  const read = path => readFileSync(join(root,path));
  const rules = read(aff);
  const utf8 = /^\s*SET\s+UTF-?8\b/im.test(rules.toString());
  const probe = spawnSync('target/release/spell-probe',['--validate',join(root,dic)],{timeout:60000,stdio:'inherit'});
  if (probe.error) throw probe.error;
  if (probe.status !== 0) {
    console.error('Rejected by Spellbook',code);
    continue;
  }
  const notice = base in notices ? notices[base] :
    [`README_${code}.txt`,`README_${base}.txt`,'README.txt','README','README.md','COPYING','LICENSES-en.txt','license.txt','README-kn_IN.txt']
      .find(name => files.includes(base+'/'+name));
  if (notice === undefined) throw Error('Select notice for '+code);
  const path = notice ? base+'/'+notice : null;
  const hash = createHash('sha256');
  let size = 0;
  for (const data of [rules,read(dic),path ? read(path) : Buffer.alloc(0)]) {
    const length = Buffer.alloc(8);
    length.writeBigUInt64LE(BigInt(data.length));
    hash.update(length).update(data);
    size += data.length;
  }
  const locale = labels[code] ?? code.replace('_','-');
  const label = lang => new Intl.DisplayNames([lang],{type:'language',languageDisplay:'standard'}).of(locale);
  (utf8 ? packages : legacy).push({code,folder,notice:path,size,hash:hash.digest('hex'),en:label('en'),ru:label('ru'),native:label(locale)});
}
console.error('Compatible downloads:',packages.length+legacy.length);
writeFileSync('assets/spelling/catalog.json',JSON.stringify({revision,packages,legacy},null,2)+'\n');
