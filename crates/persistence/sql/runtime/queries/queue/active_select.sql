SELECT s.id,s.config,s.policy FROM snapshots s JOIN control c ON c.snapshot=s.id WHERE c.singleton=1
