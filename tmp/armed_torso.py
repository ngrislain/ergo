"""Emit an ergo-model-1 document replacing a 76382p4f torso with the
medieval-guard-v3 armed torso parts (torso, arms, hands, spear, shield).
Usage: python3 armed_torso.py X Y Z [yaw_quarter_turns]  (torso position)"""
import json, sys, math
from pathlib import Path
lib = json.load(open(Path(__file__).resolve().parents[1] / 'crates/world/library/constructs.json'))
items = lib if isinstance(lib, list) else lib.get('constructs', lib)
guard = next(c for c in items if c['id'] == 'medieval-guard-v3')
keep = {'3815c01.dat', '3626ap01.dat', '3844.dat'}  # figure keeps its own
px, py, pz = map(float, sys.argv[1:4]); q = int(sys.argv[4]) if len(sys.argv) > 4 else 0
c, s = round(math.cos(q*math.pi/2)), round(math.sin(q*math.pi/2))
Y = [[c, -s, 0], [s, c, 0], [0, 0, 1]]
S = [0.008, 0.008, 0.0096]
mm = lambda A, B: [[sum(A[i][k]*B[k][j] for k in range(3)) for j in range(3)] for i in range(3)]
o = (2, 1.5, 3)
inst = []
for p in guard['parts']:
    if p['part'] in keep: continue
    R = p.get('rotation', [[1,0,0],[0,1,0],[0,0,1]])
    U = [[R[i][j]*S[j]/S[i] for j in range(3)] for i in range(3)]
    U = mm(Y, U)
    d = [p['position'][i]-o[i] for i in range(3)]
    w = [sum(Y[i][k]*d[k] for k in range(3)) for i in range(3)]
    t = [px+w[0], py+w[1], pz+w[2]]
    e = {'target': {'kind': 'part', 'id': p['part']},
         'transform': [U[0]+[t[0]], U[1]+[t[1]], U[2]+[t[2]], [0,0,0,1]]}
    e['color'] = p.get('color', 4)
    inst.append(e)
print(json.dumps({'format': 'ergo-model-1', 'schema': 2, 'root': 'main', 'definitions': {'main': inst}}))
