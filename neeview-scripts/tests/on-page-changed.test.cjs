const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const script = fs.readFileSync(path.join(__dirname, '..', 'OnPageChanged.nvjs'), 'utf8');
const pages = ['cover', 'b', 'z', 'a', 'p', 'h', 'w'].map(name => ({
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
    check([pages[2], pages[1]], 2, pages.slice(3, 7));
});
test('indexed pages select the same next spread', () => {
    check([{...pages[2], Index: 2}, {...pages[1], Index: 1}], 2, pages.slice(3, 7));
});
test('a stale index is located by its displayed path', () => {
    check([{...pages[3], Index: 0}], 1, pages.slice(4, 6));
});
test('last page has no lookahead', () => check([pages[6]], 2, []));
test('a missing path still reports the view and queues no pages', () => {
    check([pages[1], {Path: 'unknown'}], 2, []);
});
test('an empty view sends no event', () => assert.deepEqual(notified([], 2), []));
