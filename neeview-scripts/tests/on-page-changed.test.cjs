const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const script = fs.readFileSync(path.join(__dirname, '..', 'OnPageChanged.nvjs'), 'utf8');
const names = ['cover', 'b', 'z', 'a', 'p', 'h', 'w'];
for (let i = 0; i < 40; i++) names.push('x' + i);
const pages = names.map(name => ({
    Path: 'C:/本/試し読み.cbz/' + name + '.png',
}));

function notified(view, perScreen) {
    const calls = [];
    const book = {Path: 'C:/本/試し読み.cbz', ViewPages: view, Pages: pages, Config: {ViewPageSize: perScreen}};
    vm.runInNewContext(script, {nv: {Book: book}, system: (_, args) => calls.push(args)});
    return calls;
}

function check(view, perScreen, expected) {
    const calls = notified(view, perScreen);
    assert.equal(calls.length, 1);
    const sent = key => Array.from(calls[0].matchAll(new RegExp('"--' + key + '=([^"]*)"', 'g')), match => match[1]);
    assert.deepEqual(sent('view'), view.map(page => page.Path));
    assert.deepEqual(sent('next'), expected.map(page => page.Path));
}

test('40.8 spread without Index uses the current book order and advances past both visible pages', () => {
    check([pages[2], pages[1]], 2, pages.slice(3, 35));
});
test('indexed pages select the same next spread', () => {
    check([{...pages[2], Index: 2}, {...pages[1], Index: 1}], 2, pages.slice(3, 35));
});
test('a stale index is located by its displayed path', () => {
    check([{...pages[3], Index: 0}], 1, pages.slice(4, 36));
});
test('last page has no lookahead', () => check([pages[pages.length - 1]], 2, []));
test('near the end sends what is left', () => check([pages[pages.length - 3]], 1, pages.slice(-2)));
test('the script says its version', () => assert.match(notified([pages[1]], 1)[0], /--version=2/));
test('a missing path still reports the view and queues no pages', () => {
    check([pages[1], {Path: 'unknown'}], 2, []);
});
test('an empty view sends no event', () => assert.deepEqual(notified([], 2), []));
