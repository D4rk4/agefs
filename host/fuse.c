#define _GNU_SOURCE
#define FUSE_USE_VERSION 31
#include <fuse3/fuse.h>
#include <errno.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include <unistd.h>
#include <time.h>
#include <fcntl.h>

struct request {
    const char *path, *second;
    void *buffer;
    uint64_t id, offset, size, blocks;
    int64_t mtime, ctime;
    uint32_t mode, uid, gid, links;
};
enum command { ATTR, SPACE, SYNC, READ, WRITE, CREATE, MKDIR, UNLINK, RMDIR,
               RENAME, LINK, TRUNCATE, CHMOD, CHOWN, UTIMENS, GETX, LISTX, SETX, REMOVEX };
extern int age_open(const char *, int, int, void **);
extern void age_close(void *);
extern int age_call(void *, int, struct request *);
extern int age_list(const void *, const char *, uint64_t, void *,
                    int (*)(void *, const char *, uint64_t));
static void *session;
#define CALL(op, ...) age_call(session, (op), &(struct request){__VA_ARGS__})
static uint64_t handle(struct fuse_file_info *fi) { return fi ? fi->fh : 0; }

static struct timespec timestamp(int64_t n) {
    struct timespec t = {n / 1000000000, n % 1000000000};
    if (t.tv_nsec < 0) { t.tv_sec--; t.tv_nsec += 1000000000; }
    return t;
}
static int af_attr(const char *p, struct stat *st, struct fuse_file_info *fi) {
    struct request r = {.path=p,.id=handle(fi)};
    int rc = age_call(session, ATTR, &r);
    if (rc) return rc;
    *st = (struct stat){.st_mode=r.mode,.st_ino=r.id,.st_uid=r.uid,.st_gid=r.gid,
        .st_size=r.size,.st_nlink=r.links,.st_blocks=r.blocks*8,.st_blksize=4096,
        .st_mtim=timestamp(r.mtime),.st_ctim=timestamp(r.ctime),.st_atim=timestamp(r.mtime)};
    return 0;
}
static int af_space(const char *p, struct statvfs *st) {
    struct request r = {.path=p};
    int rc=age_call(session, SPACE, &r);
    if (rc) return rc;
    *st=(struct statvfs){.f_bsize=4096,.f_frsize=4096,.f_blocks=r.blocks,
        .f_bfree=r.size,.f_bavail=r.size,.f_namemax=255};
    return 0;
}
struct listing { void *buf; fuse_fill_dir_t fill; };
static int emit(void *ctx,const char *name,uint64_t pos) {
    struct listing *l=ctx;
    return l->fill(l->buf,name,NULL,(off_t)pos,0);
}
static int af_list(const char *p,void *buf,fuse_fill_dir_t fill,off_t off,
                   struct fuse_file_info *fi,enum fuse_readdir_flags flags) {
    (void)fi; (void)flags;
    if (off<0) return -EINVAL;
    return age_list(session,p,off,&(struct listing){buf,fill},emit);
}
static int af_open(const char *p,struct fuse_file_info *fi) {
    struct request r={.path=p};
    int rc=age_call(session,ATTR,&r);
    if (rc) return rc;
    if (S_ISDIR(r.mode)) return -EISDIR;
    fi->fh=r.id;
    return 0;
}
static int make_node(const char *p,mode_t mode,struct fuse_file_info *fi) {
    struct fuse_context *ctx=fuse_get_context();
    struct request r={.path=p,.mode=mode,.uid=ctx->uid,.gid=ctx->gid};
    int rc=age_call(session,fi ? CREATE : MKDIR,&r);
    if (!rc && fi) fi->fh=r.id;
    return rc;
}
static int af_mkdir(const char *p,mode_t mode) { return make_node(p,mode,NULL); }
static int af_read(const char *p,char *buf,size_t n,off_t off,struct fuse_file_info *fi) {
    if (off<0) return -EINVAL;
    return CALL(READ,.path=p,.id=handle(fi),.buffer=buf,.size=n,.offset=off);
}
static int af_write(const char *p,const char *buf,size_t n,off_t off,struct fuse_file_info *fi) {
    if (off<0) return -EINVAL;
    return CALL(WRITE,.path=p,.id=handle(fi),.buffer=(void *)buf,.size=n,.offset=off);
}
static int af_truncate(const char *p,off_t size,struct fuse_file_info *fi) {
    if (size<0) return -EINVAL;
    return CALL(TRUNCATE,.path=p,.id=handle(fi),.size=size);
}
static int af_unlink(const char *p) {return CALL(UNLINK,.path=p);}
static int af_rmdir(const char *p) {return CALL(RMDIR,.path=p);}
static int af_link(const char *p,const char *q) {return CALL(LINK,.path=p,.second=q);}
static int af_rename(const char *p,const char *q,unsigned flags) {
    if (flags & ~RENAME_NOREPLACE) return -EOPNOTSUPP;
    return CALL(RENAME,.path=p,.second=q,.mode=flags);
}
static int af_flush(const char *p,struct fuse_file_info *fi) {
    (void)fi;
    return CALL(SYNC,.path=p);
}
static int af_sync(const char *p,int data,struct fuse_file_info *fi) {
    (void)data;
    return af_flush(p,fi);
}
static int af_chmod(const char *p,mode_t mode,struct fuse_file_info *fi) {
    return CALL(CHMOD,.path=p,.id=handle(fi),.mode=mode);
}
static int af_chown(const char *p,uid_t uid,gid_t gid,struct fuse_file_info *fi) {
    return CALL(CHOWN,.path=p,.id=handle(fi),.uid=uid,.gid=gid);
}
static int af_times(const char *p,const struct timespec ts[2],struct fuse_file_info *fi) {
    struct timespec t=ts[1];
    if (t.tv_nsec==UTIME_OMIT) return 0;
    if (t.tv_nsec==UTIME_NOW && clock_gettime(CLOCK_REALTIME,&t)) return -errno;
    int64_t n;
    if (__builtin_mul_overflow(t.tv_sec,1000000000LL,&n) ||
        __builtin_add_overflow(n,t.tv_nsec,&n)) return -EOVERFLOW;
    return CALL(UTIMENS,.path=p,.id=handle(fi),.mtime=n);
}
static int af_getx(const char *p,const char *name,char *buf,size_t n) {
    return CALL(GETX,.path=p,.second=name,.buffer=buf,.size=n);
}
static int af_listx(const char *p,char *buf,size_t n) {
    return CALL(LISTX,.path=p,.buffer=buf,.size=n);
}
static int af_setx(const char *p,const char *name,const char *buf,size_t n,int flags) {
    return CALL(SETX,.path=p,.second=name,.buffer=(void *)buf,.size=n,.mode=flags);
}
static int af_removex(const char *p,const char *name) {
    return CALL(REMOVEX,.path=p,.second=name);
}
static void *af_init(struct fuse_conn_info *connection,struct fuse_config *config) {
    (void)connection;
    config->use_ino=1;
    // High-level FUSE may cache aliases as separate nodes. Until the low-level
    // invalidation path exists, always revalidate attributes and file data.
    config->attr_timeout=0;
    config->entry_timeout=0;
    config->negative_timeout=0;
    config->direct_io=1;
    return session;
}
static const struct fuse_operations ops={
    .init=af_init,
    .getxattr=af_getx,.listxattr=af_listx,.setxattr=af_setx,.removexattr=af_removex,
    .getattr=af_attr,.statfs=af_space,.readdir=af_list,.open=af_open,
    .create=make_node,.mkdir=af_mkdir,.read=af_read,.write=af_write,
    .truncate=af_truncate,.unlink=af_unlink,.rmdir=af_rmdir,.link=af_link,
    .rename=af_rename,.flush=af_flush,.fsync=af_sync,.fsyncdir=af_sync,
    .chmod=af_chmod,.chown=af_chown,.utimens=af_times,
};
int main(int argc,char **argv) {
    int ro=0,profile=0;
    if (argc<3 || argv[2][0]=='-') goto usage;
    for (int i=3;i<argc;i++) {
        if (!strcmp(argv[i],"--ro")) ro=1;
        else if (!strcmp(argv[i],"--nvme")) profile=1;
        else if (!strcmp(argv[i],"--smr")) profile=2;
        else goto usage;
    }
    int rc=age_open(argv[1],ro,profile,&session);
    if (rc) {fprintf(stderr,"agefs-fuse: %s\n",strerror(-rc));return 1;}
    char *args[]={argv[0],"-f","-s","-o",ro ?
        "ro,default_permissions,nodev,nosuid" :
        "default_permissions,nodev,nosuid",argv[2],NULL};
    rc=fuse_main(6,args,&ops,NULL);
    age_close(session);
    return rc;
usage:
    fprintf(stderr,"usage: agefs-fuse IMAGE MOUNTPOINT [--ro] [--nvme|--smr]\n");
    return 2;
}
