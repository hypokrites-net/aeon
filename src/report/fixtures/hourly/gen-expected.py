# SPDX-License-Identifier: BSD-3-Clause
"""Regenerate expected-brief-py.json from planning tools/brief.py run on this fixture root.

    python -I gen-expected.py PLANNING_TOOLS_DIR

Builds the temp git repo of git-recipe.json (the same recipe the Rust tests build), runs brief.py's own
functions (ledger_window, ledger_figures, parse_notes, last_window, daily_coded, value_facts, pace_facts)
with until = 2026-12-17T18:00Z and writes the results. Local git only; market prices never fetched."""
import datetime as dt, importlib.util, json, os, shutil, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
UNTIL = dt.datetime(2026, 12, 17, 18, tzinfo=dt.timezone.utc)


def load(tools, name, file):
    spec = importlib.util.spec_from_file_location(name, os.path.join(tools, file))
    m = importlib.util.module_from_spec(spec)
    sys.modules[name] = m
    spec.loader.exec_module(m)
    return m


OURS = '300025796+pcxmac-dev@users.noreply.github.com'


def git(repo, *args, date=None, author=OURS):
    env = dict(os.environ, GIT_AUTHOR_NAME='t', GIT_AUTHOR_EMAIL=author, GIT_COMMITTER_NAME='t',
               GIT_COMMITTER_EMAIL='t@t')
    if date:
        env.update(GIT_AUTHOR_DATE=date, GIT_COMMITTER_DATE=date)
    subprocess.run(['git', '-C', repo, *args], check=True, env=env, capture_output=True)


def build_repo(repo):
    """The recipe's commits; the Rust tests (report::tests::build_recipe) do the same."""
    recipe = json.load(open(os.path.join(HERE, 'git-recipe.json'), encoding='utf-8'))
    git(repo, 'init', '-q', '-b', 'main')
    git(repo, 'config', 'core.autocrlf', 'false')
    branches, cur = {'main'}, 'main'
    for c in recipe['commits']:
        if c['branch'] not in branches:
            git(repo, 'checkout', '-q', '-b', c['branch'])
            branches.add(c['branch'])
        elif c['branch'] != cur:
            git(repo, 'checkout', '-q', c['branch'])
        cur = c['branch']
        for path, (prefix, n) in c.get('write', {}).items():
            p = os.path.join(repo, path)
            os.makedirs(os.path.dirname(p), exist_ok=True)
            with open(p, 'w', newline='\n') as f:
                f.write(''.join(f'{prefix} {i}\n' for i in range(n)))
        for path in c.get('remove', []):
            os.remove(os.path.join(repo, path))
        git(repo, 'add', '-A')
        git(repo, 'commit', '-q', '-m', c['message'], date=c['date'], author=c.get('author', OURS))


def plain(x):
    if isinstance(x, dict):
        return {str(k): plain(v) for k, v in x.items()}
    if isinstance(x, (list, tuple, set)):
        return [plain(v) for v in x]
    if isinstance(x, dt.datetime):
        return x.astimezone(dt.timezone.utc).isoformat()
    return x


def main(tools):
    brief = load(tools, 'brief', 'brief.py')
    ledger = load(tools, 'ledger', 'ledger.py')
    pacing = brief._pacing()
    paths = sorted(os.path.join(HERE, 'ledger', p) for p in os.listdir(os.path.join(HERE, 'ledger'))
                   if p.endswith('.jsonl'))
    records = [r for p in paths for r in ledger.read(p)]
    week = UNTIL - dt.timedelta(hours=168)
    out = {'until': UNTIL.isoformat(),
           'last_24h': brief.ledger_window(records, UNTIL - dt.timedelta(hours=24), UNTIL),
           'last_7d': brief.ledger_window(records, week, UNTIL)}
    rep = json.load(open(os.path.join(HERE, 'ledger-report.json'), encoding='utf-8'))
    out['ledger_figures'] = brief.ledger_figures(rep)
    pace = {}
    for r in ledger.readings(records):
        t = brief._when(r)
        if t and week <= t < UNTIL:
            pace[r['agent']] = r
    out['pacing'] = pace
    notes = brief.parse_notes(open(os.path.join(HERE, 'brief', 'notes.md'), encoding='utf-8').read())
    out['headline'], sections = notes['headline'], notes['sections']
    out['needs_you'] = [(brief.split_row(x) + ['', '', ''])[:3] for x in sections.get('Needs you', [])]

    tmp = tempfile.mkdtemp(prefix='aeon-gen-')
    try:
        repo = os.path.join(tmp, 'repo')
        os.makedirs(repo)
        build_repo(repo)
        tz = brief.local_tz()
        day24 = brief.last_window(UNTIL, records, 24, root=HERE, repos=[repo])
        day7 = brief.last_window(UNTIL, records, 168, root=HERE, repos=[repo])
        coded = brief.daily_coded(UNTIL.astimezone(tz).date(), [repo], tz=tz)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    keep = ('commits', 'by_repo', 'added', 'removed', 'git_agents', 'coded_lines')
    for key, w in (('git_24h', day24), ('git_7d', day7)):
        g = {k: w[k] for k in keep}
        # brief.py keeps nobody's (upstream) commits under None; aeon lists no such agent
        g['git_agents'] = {a: v for a, v in g['git_agents'].items() if a is not None}
        out[key] = g
    out['day_coded'] = sorted([d.isoformat(), a, n] for (d, a), n in coded.items())

    def no_fetch():
        raise OSError('no network in fixtures')
    vkeep = ('sigma', 'sigma_fallback', 'sigma_n', 'used', 'partial', 'budget', 'per_task', 'ratio', 'pct', 'z',
             'agents', 'market_per_line', 'tokens_per_line', 'bar', 'ratio_a')
    for key, led in (('value', out['ledger_figures']), ('value_no_ledger', None)):
        v = brief.value_facts(records, day24, coded, tz=tz, root=HERE, fetch=no_fetch, ledger=led)
        out[key] = {k: v[k] for k in vkeep}
    val = brief._load('value', 'value.py')
    ratios = [0.5, 1.2, 2.0, 3.5, 0.8, None, 0]
    sd, fb = val.sigma(ratios)
    out['sigma_case'] = {'ratios': ratios, 'sigma': sd, 'fallback': fb,
                         'z': [val.zscore(r, sd) for r in (0.01, 0.3, 1.0, 2.0, 40.0)],
                         'pct': [val.percentile(r, sd) for r in (0.01, 0.3, 1.0, 2.0, 40.0)]}
    lines = pacing.all_readings(os.path.join(HERE, 'ledger'), ledger.read)
    pf = brief.pace_facts(lines, UNTIL)
    series, starts = pacing.current_week(lines, UNTIL)
    out['pace_chart'] = {'lines': pf['lines'], 'resets': pf['resets'],
                         'series': {a: [[d, p, t] for d, p, t in pts] for a, pts in series.items()},
                         'starts': starts, 'models': pacing.models(lines, starts)}
    with open(os.path.join(HERE, 'expected-brief-py.json'), 'w', encoding='utf-8', newline='\n') as f:
        json.dump(plain(out), f, indent=1, sort_keys=True, ensure_ascii=False)
        f.write('\n')


if __name__ == '__main__':
    main(sys.argv[1])
