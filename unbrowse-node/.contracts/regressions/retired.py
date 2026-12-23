"""Owner CLI with isolated, synthetic, offline records. No website sign-ins."""
import json, os, subprocess as sp, tempfile
from pathlib import Path
exe=Path(os.getenv("CARGO_TARGET_DIR","target")).absolute()/os.getenv("QA_PROFILE","debug")/"unbrowse-node"
with tempfile.TemporaryDirectory() as t:
    root=Path(t)/'.unbrowse'
    root.mkdir()
    env=dict(os.environ,HOME=t,UNBROWSE_HOME=str(root),UNBROWSE_ROOT_KEY_FILE='1')
    def call(*args,data='',expect=True):
        p=sp.run([exe,'vault',*args],env=env,input=data,capture_output=True,text=True)
        if expect:
            assert p.returncode==0, 'vault '+args[0]+' did not succeed'
        else:
            assert p.returncode!=0
        return p.stdout
    def sealed():
        return json.loads((root/'vault.sealed.json').read_text())['items']
    call('add','portal.example','fixture','--stored',data='fake-old')
    call('add','portal.example','another','--stored',data='fake-other')
    call('code','portal.example','fixture',data='JBSWY3DPEHPK3PXP')
    index=json.loads((root/'vault.json').read_text())['items']
    version=call('revision','portal.example','fixture').strip()
    before=sealed()
    assert len(before)==3
    call('retire-confirmed','portal.example','fixture',version)
    after=sealed()
    assert len(after)==3 and 'archive|portal.example|fixture' in after, 'missing encrypted archive'
    assert 'password|portal.example|fixture' not in after
    assert len(after.items() & before.items())==2
    call('revision','portal.example','fixture',expect=False)
    assert 'retired' in call('list')
    call('retire-confirmed','portal.example','fixture',version)
    assert sealed()==after
    call('import','-',data='url,username,password\nhttps://portal.example,fixture,fake-old\n')
    assert sealed()==after, 'an import restored a retired password'
    call('add','portal.example','fixture','--stored',data='fake-old',expect=False)
    assert sealed()==after
    call('restore-archived','portal.example','fixture')
    restored=call('revision','portal.example','fixture').strip()
    assert restored != version
    call('retire-confirmed','portal.example','fixture',version,expect=False)
    call('retire-confirmed','portal.example','fixture',restored)
    call('replace-retired','portal.example','fixture',data='fake-new')
    assert len(sealed())==3 and len(after.items() & sealed().items())==2
    call('restore-archived','portal.example','fixture',expect=False)
    assert 'retired' not in call('list')
    call('retire-confirmed','portal.example','fixture',version,expect=False)
    assert len(sealed())==3
    print('Encrypted archive, restore, repeat, import protection, code preservation and replacement passed')
