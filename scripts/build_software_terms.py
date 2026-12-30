"""Extract software vocabulary from the pinned dictionaries in QUERY-GRAMMAR.md."""

import argparse
import csv
import hashlib
import json
import re
from collections import defaultdict
from pathlib import Path

from build_code_dictionary import SOURCE

CEDICT = 'fd2ce0ba7901dbe29a9694d0b702628fee064499d49685dfa5c667f14766eef5'
DOMAIN = re.compile(r'\((?:computing|computer science|software|programming|Internet|electronics|graphic design)\)')


def generate(ecdict, cedict):
    for source, expected in ((ecdict, SOURCE), (cedict, CEDICT)):
        if hashlib.sha256(source.read_bytes()).hexdigest() != expected:
            raise ValueError(f'Unexpected dictionary revision: {source}')
    entries, compounds = {}, []
    with ecdict.open(encoding='utf-8', newline='') as stream:
        for row in csv.DictReader(stream):
            word, gloss = row['word'], row['translation']
            if re.fullmatch('[a-z]{2,24}', word):
                entries[word] = gloss
            elif '[计]' in gloss and re.fullmatch('[a-z]{3,24} [a-z]{3,24}', word):
                compounds.append((word, gloss))

    terms = defaultdict(dict)
    for _, zh, _, senses, *_ in json.loads(cedict.read_bytes())['all']:
        if not re.fullmatch('[一-鿿]{2,8}', zh):
            continue
        for item in [senses] if isinstance(senses, str) else senses:
            for sense in item.split('; '):
                word = re.sub(r'\([^()]*\)', '', sense).strip().removeprefix('to ')
                if not re.fullmatch('[a-z]{3,24}', word):
                    continue
                if DOMAIN.search(sense):
                    terms[zh][word] = 0
                    continue
                # Accept abbreviated forms only when an independent computing
                # gloss begins with the same character and preserves their order.
                computing = entries.get(word, '').partition('[计]')[2].split(r'\n')[0]
                if any(re.match('.*?'.join(zh), part) for part in re.findall('[一-鿿]{2,10}', computing)):
                    terms[zh].setdefault(word, 1)

    # Infer a modifier from alternate translations of the same compound.
    # Both the short and expanded forms must end in a known head translation.
    for phrase, gloss in compounds:
        modifier, head = phrase.split()
        left, right = entries.get(modifier, ''), entries.get(head, '')
        if '[计]' not in left:
            continue
        forms = re.findall('[一-鿿]{2,9}', gloss)
        for form in forms:
            for i in range(2, len(form)):
                suffix = form[i:]
                if suffix in right and form[0] in left and form[0] + suffix in forms:
                    terms[form[:i]].setdefault(modifier, 2)
    for zh, votes in sorted(terms.items()):
        print(zh, *sorted(votes, key=votes.get)[:2], sep='\t')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('ecdict', type=Path)
    parser.add_argument('cedict', type=Path)
    args = parser.parse_args()
    generate(args.ecdict, args.cedict)
