// Independent golden RESP2 descriptor rows from SECURITY.md.
pub const COMMAND_REPLY: &[u8] = concat!(
    "*14\r\n",
    "*7\r\n$4\r\nauth\r\n:2\r\n*1\r\n+no_auth\r\n:0\r\n:0\r\n:0\r\n*0\r\n",
    "*7\r\n$7\r\ncommand\r\n:1\r\n*0\r\n:0\r\n:0\r\n:0\r\n*0\r\n",
    "*7\r\n$6\r\nconfig\r\n:3\r\n*0\r\n:0\r\n:0\r\n:0\r\n*0\r\n",
    "*7\r\n$6\r\ndbsize\r\n:1\r\n*1\r\n+readonly\r\n:0\r\n:0\r\n:0\r\n*0\r\n",
    "*7\r\n$3\r\ndel\r\n:-2\r\n*1\r\n+write\r\n:1\r\n:-1\r\n:1\r\n*0\r\n",
    "*7\r\n$4\r\necho\r\n:2\r\n*0\r\n:0\r\n:0\r\n:0\r\n*0\r\n",
    "*7\r\n$6\r\nexists\r\n:-2\r\n*1\r\n+readonly\r\n:1\r\n:-1\r\n:1\r\n*0\r\n",
    "*7\r\n$6\r\nexpire\r\n:3\r\n*1\r\n+write\r\n:1\r\n:1\r\n:1\r\n*0\r\n",
    "*7\r\n$3\r\nget\r\n:2\r\n*1\r\n+readonly\r\n:1\r\n:1\r\n:1\r\n*0\r\n",
    "*7\r\n$4\r\ninfo\r\n:-1\r\n*0\r\n:0\r\n:0\r\n:0\r\n*0\r\n",
    "*7\r\n$4\r\nping\r\n:-1\r\n*0\r\n:0\r\n:0\r\n:0\r\n*0\r\n",
    "*7\r\n$4\r\nquit\r\n:1\r\n*1\r\n+no_auth\r\n:0\r\n:0\r\n:0\r\n*0\r\n",
    "*7\r\n$3\r\nset\r\n:3\r\n*1\r\n+write\r\n:1\r\n:1\r\n:1\r\n*0\r\n",
    "*7\r\n$3\r\nttl\r\n:2\r\n*1\r\n+readonly\r\n:1\r\n:1\r\n:1\r\n*0\r\n",
)
.as_bytes();
