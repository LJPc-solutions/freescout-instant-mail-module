"""mail.py NAME COUNT SECONDS BOXES [settle]: sends COUNT made up messages over SECONDS to random boxes and checks
that FreeScout saved each one exactly once. Prints the time from delivery to the thread in the database."""
import datetime, imaplib, random, subprocess, sys, time, os
name, count, seconds, boxes = sys.argv[1], int(sys.argv[2]), float(sys.argv[3]), sys.argv[4].split(",")
settle = float(sys.argv[5]) if len(sys.argv) > 5 else 15
lab = os.path.join(os.path.dirname(os.path.abspath(__file__)), "lab.sh")
def run(*a): return subprocess.run([lab, *a], check=True, capture_output=True, text=True).stdout.strip()
def sql(q): return [l.split("\t") for l in run("sql", name, q).splitlines()]
ip = run("ip", name, "imap")
tag = f"t{int(time.time())}p{os.getpid()}"
clients = {}
for b in boxes:
    c = clients[b] = imaplib.IMAP4(ip); c.login(f"box{b}@example.test", "test-password")
sent = {}
start = time.time()
times = sorted(random.uniform(0, seconds) for _ in range(count))
for i, at in enumerate(times):
    time.sleep(max(0, start + at - time.time()))
    b = random.choice(boxes); mid = f"{tag}-{i}@example.com"
    text = (f"From: Sender {i} <s{tag}{i}@example.com>\r\nTo: box{b}@example.test\r\nSubject: {tag} {i}\r\nMessage-ID: <{mid}>\r\n"
            f"Date: {datetime.datetime.now(datetime.timezone.utc):%a, %d %b %Y %H:%M:%S +0000}\r\n\r\nMessage {i}\r\n")
    ok, _ = clients[b].append("INBOX", None, None, text.encode()); assert ok == "OK"
    sent[mid] = (time.time(), b)
end = time.time() + settle
while time.time() < end:
    if int(sql(f"select count(distinct message_id) from arrivals where message_id like '{tag}-%'")[0][0]) >= count: break
    time.sleep(0.5)
time.sleep(2)
got = {}
for mid, at in sql(f"select message_id, unix_timestamp(at) from arrivals where message_id like '{tag}-%'"): got.setdefault(mid, []).append(float(at))
missing = [m for m in sent if m not in got]; double = [m for m in got if len(got[m]) > 1]
empty = int(sql("select count(*) from conversations c where not exists (select 1 from threads t where t.conversation_id=c.id)")[0][0])
convs = int(sql(f"select count(*) from conversations where subject like '{tag} %'")[0][0])
clashes = int(sql(f"select count(*) from activity_logs where properties like '%Duplicate entry%{tag}-%'")[0][0])
wait = sorted(got[m][0] - sent[m][0] for m in got)
p = lambda q: f"{wait[min(len(wait)-1, int(q*len(wait)))]:.1f}s" if wait else "-"
print(f"sent {count}, missing {len(missing)}, double {len(double)}, conversations {convs}, empty conversations {empty}, clashes {clashes}; "
      f"half within {p(.5)}, 90% within {p(.9)}, longest {p(1)}")
# CLASH=1: the control without the mutex, which has to clash.
sys.exit(bool(missing or double or empty or convs != count or bool(clashes) != bool(os.environ.get('CLASH'))))
