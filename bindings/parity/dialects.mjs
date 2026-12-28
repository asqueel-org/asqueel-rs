import fs from 'node:fs';
import {openCompiler} from '../../../asqueel-js/src/compiler-node.js';
const {source, cases} = JSON.parse(fs.readFileSync(0, 'utf8'));
const compile = openCompiler(source, false);
process.stdout.write(JSON.stringify(cases.map(q => JSON.parse(compile(JSON.stringify(q))))));
